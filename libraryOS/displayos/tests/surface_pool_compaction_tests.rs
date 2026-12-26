#[path = "../src/ui/window/surface_pool.rs"]
mod surface_pool;
use surface_pool::{Backing, allocate, compact, reserve_resize};

fn pixels_at(pool: &[u32], backing: Backing) -> &[u32] {
    let length = backing.width as usize * backing.height as usize;
    &pool[backing.offset..backing.offset + length]
}

#[test]
fn actual_window_sizes_in_reversed_z_order_preserve_both_source_backings() {
    let dawn = Backing {
        offset: 0,
        width: 1278,
        height: 696,
    };
    let a = Backing {
        offset: 889488,
        width: 318,
        height: 188,
    };
    let b = Backing {
        offset: 949272,
        width: 298,
        height: 168,
    };
    let mut pool = vec![0xff000000; 1_048_576];
    for (i, pixel) in pool[a.offset..b.offset].iter_mut().enumerate() {
        *pixel = 0xff182b45 ^ i as u32;
    }
    let mut cursor = b.offset + 298 * 168;
    for (i, pixel) in pool[b.offset..cursor].iter_mut().enumerate() {
        *pixel = 0xff1a3440 ^ i as u32;
    }
    let expected_a = pixels_at(&pool, a).to_vec();
    let expected_b = pixels_at(&pool, b).to_vec();
    let mut z_order = [dawn, b, a]; // bring_to_front(A) precedes moving B.
    compact(&mut pool, &mut z_order, &mut cursor).unwrap();
    assert_eq!(z_order, [dawn, b, a]);
    assert_eq!(pixels_at(&pool, z_order[2]), expected_a);
    assert_eq!(pixels_at(&pool, z_order[1]), expected_b);
    let used = cursor;
    assert_eq!(
        reserve_resize(z_order[1], 298, 168, &mut cursor, pool.len()),
        Some(b)
    );
    assert_eq!(cursor, used, "moving a same-size surface must not allocate");
    assert_eq!(pixels_at(&pool, z_order[2]), expected_a);
}

#[test]
fn source_order_compacts_holes_without_reordering_window_slots() {
    let mut pool: Vec<u32> = (0..128).collect();
    let mut cursor = 80;
    let mut backings = [
        Backing {
            offset: 60,
            width: 4,
            height: 5,
        },
        Backing {
            offset: 10,
            width: 3,
            height: 4,
        },
        Backing {
            offset: 30,
            width: 5,
            height: 3,
        },
    ];
    let expected: Vec<_> = backings
        .iter()
        .map(|b| pixels_at(&pool, *b).to_vec())
        .collect();
    compact(&mut pool, &mut backings, &mut cursor).unwrap();
    assert_eq!(
        backings.iter().map(|b| b.offset).collect::<Vec<_>>(),
        [27, 0, 12]
    );
    assert_eq!(cursor, 47);
    for (index, backing) in backings.iter().enumerate() {
        assert_eq!(pixels_at(&pool, *backing), expected[index]);
    }
}

#[test]
fn every_invalid_plan_leaves_pixels_cursor_and_metadata_unchanged() {
    let good = Backing {
        offset: 8,
        width: 4,
        height: 4,
    };
    for (mut backings, mut cursor) in [
        (vec![good, good], 64),
        (vec![good, Backing { offset: 16, ..good }], 64),
        (
            vec![Backing {
                offset: usize::MAX,
                ..good
            }],
            64,
        ),
        (vec![Backing { offset: 63, ..good }], 64),
        (vec![Backing { width: -1, ..good }], 64),
        (
            vec![Backing {
                width: i32::MAX,
                height: i32::MAX,
                ..good
            }],
            64,
        ),
        (vec![good; surface_pool::MAX_BACKINGS + 1], 64),
        (vec![good], 129),
    ] {
        let mut pool: Vec<u32> = (0..128).collect();
        let before_pool = pool.clone();
        let before_backings = backings.clone();
        let before_cursor = cursor;
        assert!(compact(&mut pool, &mut backings, &mut cursor).is_err());
        assert_eq!(pool, before_pool);
        assert_eq!(backings, before_backings);
        assert_eq!(cursor, before_cursor);
    }
}

#[test]
fn full_pool_reuses_same_size_and_failed_growth_does_not_reserve_or_change_backing() {
    let old = Backing {
        offset: 16,
        width: 10,
        height: 10,
    };
    let mut cursor = 116;
    assert_eq!(reserve_resize(old, 10, 10, &mut cursor, 116), Some(old));
    assert_eq!(cursor, 116);
    assert_eq!(reserve_resize(old, 11, 10, &mut cursor, 116), None);
    assert_eq!(cursor, 116);
    assert_eq!(allocate(&mut cursor, 116, i32::MAX, i32::MAX), None);
    assert_eq!(cursor, 116);
}

#[test]
fn empty_backing_can_grow_after_compaction_moves_the_allocation_frontier_left() {
    let mut cursor = 120;
    let old = Backing {
        offset: 100,
        width: 4,
        height: 5,
    };
    let empty = reserve_resize(old, 0, 0, &mut cursor, 256).unwrap();
    let mut pool = vec![0x55u32; 256];
    let mut backings = [
        empty,
        Backing {
            offset: 20,
            width: 4,
            height: 5,
        },
    ];
    compact(&mut pool, &mut backings, &mut cursor).unwrap();
    assert_eq!(cursor, 20);
    let grown = reserve_resize(backings[0], 10, 10, &mut cursor, pool.len()).unwrap();
    assert_eq!(grown.offset, 20);
    assert_eq!(cursor, 120);
    assert_eq!(pixels_at(&pool, backings[1]), &[0x55; 20]);
}

#[test]
fn repeated_tile_resizes_preserve_neighbors_and_the_intersecting_pixels() {
    let original = Backing {
        offset: 7,
        width: 5,
        height: 4,
    };
    let mut slots = [
        Backing {
            offset: 30,
            width: 3,
            height: 2,
        },
        original,
        Backing {
            offset: 1,
            width: 2,
            height: 2,
        },
    ];
    let mut cursor = 36;
    let mut pixels: Vec<u32> = (0..64).collect();
    let neighbors = [
        pixels_at(&pixels, slots[0]).to_vec(),
        pixels_at(&pixels, slots[2]).to_vec(),
    ];
    for (width, height) in [(7, 3), (3, 8), (3, 2), (9, 6), (0, 0), (6, 4)] {
        let old = slots[1];
        let contents = pixels_at(&pixels, old).to_vec();
        surface_pool::resize_tile(&mut pixels, &mut slots, 1, &mut cursor, width, height, 99)
            .unwrap();
        let tile = pixels_at(&pixels, slots[1]);
        for y in 0..height {
            for x in 0..width {
                let expected = if x < old.width && y < old.height {
                    contents[(y * old.width + x) as usize]
                } else {
                    99
                };
                assert_eq!(tile[(y * width + x) as usize], expected);
            }
        }
        assert_eq!(pixels_at(&pixels, slots[0]), neighbors[0]);
        assert_eq!(pixels_at(&pixels, slots[2]), neighbors[1]);
        assert_eq!(cursor, (10 + width * height) as usize);
    }
    let before = (pixels.clone(), slots, cursor);
    assert!(surface_pool::resize_tile(&mut pixels, &mut slots, 1, &mut cursor, 11, 5, 99).is_err());
    assert_eq!((pixels, slots, cursor), before);
}

#[test]
fn four_terminals_fit_beside_the_desktop_and_a_closed_one_gives_its_pixels_back() {
    // The desktop at 1280x720 and a terminal's client over its work area.
    let manager = include_str!("../src/ui/window/manager.rs");
    let capacity: usize = manager
        .split("const SURF_POOL_BASE_PIXELS: usize = ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .map(|digits| digits.replace('_', "").parse().unwrap())
        .unwrap();
    let mut cursor = 0;
    let mut windows = vec![Backing {
        offset: allocate(&mut cursor, capacity, 1280, 720).unwrap(),
        width: 1280,
        height: 720,
    }];
    for _ in 0..4 {
        windows.push(Backing {
            offset: allocate(&mut cursor, capacity, 813, 564).unwrap(),
            width: 813,
            height: 564,
        });
    }
    // Opened and closed over and over, the same terminal always finds room:
    // what the closed one held comes back when the rest are packed.
    let mut pool = vec![0u32; capacity];
    for turn in 0..40 {
        windows.remove(1 + turn % 4);
        if allocate(&mut cursor, capacity, 813, 564).is_none() {
            compact(&mut pool, &mut windows, &mut cursor).unwrap();
            assert!(
                allocate(&mut cursor, capacity, 813, 564).is_some(),
                "turn {turn}"
            );
        }
        let offset = cursor - 813 * 564;
        windows.push(Backing {
            offset,
            width: 813,
            height: 564,
        });
    }
    // A larger display is given the same proportion, and its terminals are
    // larger with it: at 1920x1080 the work area leaves each one 1419x948.
    assert!(
        manager.contains(
            "display.saturating_mul(SURF_POOL_BASE_PIXELS) / SURF_POOL_BASE_DISPLAY_PIXELS"
        )
    );
    assert!(manager.contains("const SURF_POOL_BASE_DISPLAY_PIXELS: usize = 1280 * 720;"));
    let capacity = 1920 * 1080 * capacity / (1280 * 720);
    let mut cursor = 0;
    assert!(allocate(&mut cursor, capacity, 1920, 1080).is_some());
    for terminal in 0..4 {
        assert!(
            allocate(&mut cursor, capacity, 1419, 948).is_some(),
            "terminal {terminal}"
        );
    }
}
