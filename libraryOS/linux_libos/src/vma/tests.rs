use super::*;

const P: u64 = PAGE;

#[test]
fn unmap_covers_stack_even_when_only_the_last_rounded_page_hits() {
    let sp = 0x3383d3220;
    assert!(unmaps_stack(0x3383d2000, 1, sp));
    let lo = 0x20000;
    let sp = lo + UNMAP_STACK_BYTES as u64;
    assert!(!unmaps_stack(lo - P, P, sp));
    assert!(unmaps_stack(lo - P, P + 1, sp));
    assert!(!unmaps_stack(sp, P, sp));
    assert!(!unmaps_stack(lo, 0, sp));
    assert!(!unmaps_stack(lo, u64::MAX, sp));
    assert!(!unmaps_stack(lo + 1, P, sp));
    let image = include_str!("../image/mod.rs");
    let fast = image
        .split_once("pub(crate) fn fast_mask()")
        .unwrap()
        .1
        .split_once("mask[(")
        .unwrap()
        .0;
    assert!(!fast.contains("memory::NR_MUNMAP"));
}

#[test]
fn unmap_protects_the_complete_vfork_work_region() {
    let lo = 0x30000;
    let hi = lo + crate::clone::VFORK_WORK_BYTES;
    assert!(unmap_hits(lo, P, lo, hi));
    assert!(unmap_hits(hi - P, 1, lo, hi));
    assert!(unmap_hits(lo - P, P + 1, lo, hi));
    assert!(!unmap_hits(lo - P, P, lo, hi));
    assert!(!unmap_hits(hi, P, lo, hi));
}

#[test]
fn unmap_preserves_inflight_frames_and_refuses_incomplete_census() {
    let free = |owner, live: &[u32], total| unmap_frame_free(owner, 3, 7, live, total);
    assert!(free((0, 0), &[], 0));
    assert!(free((3, 7), &[7], 1));
    assert!(free((3, 8), &[7, 4104], 2));
    assert!(!free((3, 4104), &[7, 4104], 2));
    assert!(!free((3, 8), &[7], 2));
    assert!(!free((3, 8), &[2], 1));
    assert!(!free((4, 7), &[7], 1));
}

fn runs<const N: usize>(space: &Space<N>) -> Vec<(u64, u64)> {
    space.runs().iter().map(|r| (r.start, r.end)).collect()
}

fn want(hint: u64, len: u64) -> Want {
    Want {
        hint,
        len,
        private: true,
        reservation: false,
    }
}

#[test]
fn taken_ranges_merge_and_release_splits() {
    let mut space = Space::<8>::new();
    space.occupy(MMAP_BASE + 4 * P, MMAP_BASE + 6 * P);
    space.occupy(MMAP_BASE, MMAP_BASE + 2 * P);
    // Adjacent and overlapping ranges merge into one.
    space.occupy(MMAP_BASE + 2 * P, MMAP_BASE + 3 * P);
    space.occupy(MMAP_BASE + 5 * P, MMAP_BASE + 8 * P);
    assert_eq!(
        runs(&space),
        vec![
            (MMAP_BASE, MMAP_BASE + 3 * P),
            (MMAP_BASE + 4 * P, MMAP_BASE + 8 * P)
        ]
    );
    assert!(!space.free(MMAP_BASE + 2 * P, MMAP_BASE + 4 * P));
    assert!(space.free(MMAP_BASE + 3 * P, MMAP_BASE + 4 * P));
    assert!(space.release(MMAP_BASE + 5 * P, MMAP_BASE + 6 * P));
    assert_eq!(
        runs(&space),
        vec![
            (MMAP_BASE, MMAP_BASE + 3 * P),
            (MMAP_BASE + 4 * P, MMAP_BASE + 5 * P),
            (MMAP_BASE + 6 * P, MMAP_BASE + 8 * P)
        ]
    );
    // Releasing a hole changes nothing; one over several runs drops them.
    assert!(!space.release(MMAP_BASE + 3 * P, MMAP_BASE + 4 * P));
    assert!(space.release(MMAP_BASE + P, MMAP_BASE + 7 * P));
    assert_eq!(
        runs(&space),
        vec![
            (MMAP_BASE, MMAP_BASE + P),
            (MMAP_BASE + 7 * P, MMAP_BASE + 8 * P)
        ]
    );
}

#[test]
fn a_full_table_only_errs_toward_taken() {
    let mut space = Space::<2>::new();
    space.occupy(MMAP_BASE, MMAP_BASE + P);
    space.occupy(MMAP_BASE + 10 * P, MMAP_BASE + 11 * P);
    // No room: the new range swallows the smaller gap (to its right).
    space.occupy(MMAP_BASE + 8 * P, MMAP_BASE + 9 * P);
    assert_eq!(
        runs(&space),
        vec![
            (MMAP_BASE, MMAP_BASE + P),
            (MMAP_BASE + 8 * P, MMAP_BASE + 11 * P)
        ]
    );
    assert!(!space.free(MMAP_BASE + 9 * P, MMAP_BASE + 10 * P));
    // A split the table cannot hold keeps the whole range taken.
    assert!(!space.release(MMAP_BASE + 9 * P, MMAP_BASE + 10 * P));
    assert_eq!(space.runs().len(), 2);
    assert!(!space.free(MMAP_BASE + 9 * P, MMAP_BASE + 10 * P));
    // Releasing an edge needs no new entry.
    assert!(space.release(MMAP_BASE + 8 * P, MMAP_BASE + 9 * P));
    assert!(space.free(MMAP_BASE + 8 * P, MMAP_BASE + 9 * P));
}

#[test]
fn placement_is_bottom_up_from_the_cursor_and_reuses_released_addresses() {
    let mut space = Space::<16>::new();
    let a = space.place(want(0, 2 * P)).unwrap();
    assert_eq!((a.start, a.auto, a.guess), (MMAP_BASE, true, None));
    space.commit(a, a.start, 2 * P, want(0, 2 * P));
    let b = space.place(want(0, P)).unwrap();
    assert_eq!(b.start, MMAP_BASE + 2 * P);
    space.commit(b, b.start, P, want(0, P));
    assert_eq!(space.cursor(), MMAP_BASE + 3 * P);
    // The cursor falls back to the lowest released address.
    assert!(space.release(MMAP_BASE, MMAP_BASE + P));
    assert_eq!(space.cursor(), MMAP_BASE);
    assert_eq!(space.place(want(0, P)).unwrap().start, MMAP_BASE);
    // Too large for the hole: the first fit after it.
    assert_eq!(
        space.place(want(0, 2 * P)).unwrap().start,
        MMAP_BASE + 3 * P
    );
}

#[test]
fn a_free_hint_in_a_window_is_used_and_a_taken_or_low_one_is_not() {
    let mut space = Space::<16>::new();
    let hint = MMAP_BASE + 100 * P;
    let spot = space.place(want(hint + 5, P)).unwrap();
    assert_eq!((spot.start, spot.auto), (hint, false));
    space.commit(spot, spot.start, P, want(hint, P));
    // A hint does not move the cursor.
    assert_eq!(space.cursor(), MMAP_BASE);
    let taken = space.place(want(hint, P)).unwrap();
    assert_eq!((taken.start, taken.auto), (MMAP_BASE, true));
    // A shared mapping never takes a private-band hint.
    let shared = Want {
        private: false,
        ..want(STANDARD_BAND.0, P)
    };
    assert_eq!(space.place(shared).unwrap().start, MMAP_BASE);
    // A private one there is a guess of the layout until admitted.
    let guess = space.place(want(STANDARD_BAND.0, P)).unwrap();
    assert_eq!(guess.guess, Some(Band::Standard));
    space.commit(guess, guess.start, P, want(STANDARD_BAND.0, P));
    assert_eq!(space.band(), Band::Standard);
    // A hint outside every window is ignored.
    assert_eq!(space.place(want(0x1000_0000, P)).unwrap().start, MMAP_BASE);
}

#[test]
fn private_mappings_past_the_primary_window_go_to_the_band() {
    let mut space = Space::<16>::new();
    space.occupy(MMAP_BASE, PRIMARY_END - P);
    let spot = space.place(want(0, 2 * P)).unwrap();
    assert_eq!((spot.start, spot.guess), (WIDE_BAND.0, Some(Band::Wide)));
    // The Kernel refused the wide band: the standard one is next.
    space.set_band(Band::Standard);
    let spot = space.place(want(0, 2 * P)).unwrap();
    assert_eq!((spot.start, spot.guess), (STANDARD_BAND.0, None));
    let shared = Want {
        private: false,
        ..want(0, 2 * P)
    };
    assert_eq!(space.place(shared), None);
}

#[test]
fn a_large_power_of_two_reservation_prefers_its_alignment() {
    let mut space = Space::<16>::new();
    space.set_band(Band::Wide);
    space.occupy(MMAP_BASE, MMAP_BASE + P);
    let len = 8u64 << 30;
    let reservation = Want {
        reservation: true,
        ..want(0, len)
    };
    let spot = space.place(reservation).unwrap();
    assert_eq!(spot.start % len, 0);
    assert!(spot.start >= WIDE_BAND.0);
    space.commit(spot, spot.start, len, reservation);
    // A large reservation leaves the cursor for ordinary mappings.
    assert_eq!(space.cursor(), MMAP_BASE);
    // A hint aligned to a small power of two keeps that alignment.
    let small = Want {
        reservation: true,
        ..want(MMAP_BASE + 0x40_0000, 0x40_0000)
    };
    assert_eq!(space.place(small).unwrap().start, MMAP_BASE + 0x40_0000);
}

#[test]
fn mmap_arguments_are_validated_as_linux_does() {
    let anon = (wire::MAP_PRIVATE | wire::MAP_ANONYMOUS) as u64;
    let args = map_args(
        0,
        1,
        3,
        anon | wire::MAP_STACK as u64 | wire::MAP_NORESERVE as u64,
        0,
    )
    .unwrap();
    assert_eq!(args.len, P);
    assert_eq!(args.flags, wire::MAP_PRIVATE | wire::MAP_ANONYMOUS);
    assert_eq!(args.fixed, None);
    assert!(args.want().reservation == false && args.want().private);
    let none = map_args(MMAP_BASE, P, 0, anon, 0).unwrap();
    assert!(none.want().reservation);
    assert_eq!(map_args(0, 0, 3, anon, 0), Err(-EINVAL));
    assert_eq!(
        map_args(0, P, 3, wire::MAP_ANONYMOUS as u64, 0),
        Err(-EINVAL)
    );
    assert_eq!(
        map_args(MMAP_BASE + 1, P, 3, anon | wire::MAP_FIXED as u64, 0),
        Err(-EINVAL)
    );
    assert_eq!(
        map_args(0, P, 3, anon | wire::MAP_FIXED_NOREPLACE as u64, 0),
        Err(-EINVAL)
    );
    assert_eq!(map_args(0, u64::MAX, 3, anon, 0), Err(-ENOMEM));
    assert_eq!(map_args(0, P, 3, wire::MAP_PRIVATE as u64, 1), Err(-EINVAL));
    let validate = wire::MAP_SHARED_VALIDATE as u64;
    assert_eq!(
        map_args(0, P, 3, validate | wire::MAP_SYNC as u64, 0),
        Err(-EOPNOTSUPP)
    );
    let shared = map_args(0, P, 0x13, validate, 0).unwrap();
    assert!(shared.shared() && !shared.want().private);
    assert_eq!(shared.prot, 3);
    let fixed = map_args(MMAP_BASE, P, 3, anon | wire::MAP_FIXED_NOREPLACE as u64, 0).unwrap();
    assert_eq!(fixed.fixed, Some(true));
    // What the libOS issues is the Kernel's fixed form.
    let issued = fixed.flags | wire::MAP_FIXED_NOREPLACE;
    assert!(wire::fixed_map_v1(MMAP_BASE, P, 3, issued as u64).is_some());
    // A hint below the mapping window is none.
    assert_eq!(map_args(0x4000_0000, P, 3, anon, 0).unwrap().want().hint, 0);
}

#[test]
fn the_break_maps_and_unmaps_whole_pages_inside_its_window() {
    let at = Break::new();
    assert_eq!(break_step(at, 0), BreakStep::Stay);
    assert_eq!(break_step(at, BREAK_BASE - 1), BreakStep::Stay);
    assert_eq!(break_step(at, BREAK_END + 1), BreakStep::Stay);
    assert_eq!(break_step(at, BREAK_BASE), BreakStep::Move);
    assert_eq!(
        break_step(at, BREAK_BASE + 1),
        BreakStep::Map {
            start: BREAK_BASE,
            end: BREAK_BASE + P
        }
    );
    let grown = Break {
        current: BREAK_BASE + 3 * P - 8,
        mapped_end: BREAK_BASE + 3 * P,
    };
    assert_eq!(break_step(grown, BREAK_BASE + 3 * P), BreakStep::Move);
    assert_eq!(
        break_step(grown, BREAK_BASE + P),
        BreakStep::Unmap {
            start: BREAK_BASE + P,
            end: BREAK_BASE + 3 * P
        }
    );
    assert_eq!(
        break_step(grown, BREAK_END),
        BreakStep::Map {
            start: BREAK_BASE + 3 * P,
            end: BREAK_END
        }
    );
}

#[test]
fn madvise_discards_on_dontneed_and_ignores_known_hints() {
    assert_eq!(advice(MMAP_BASE, 0, 99), Advice::Answer(0));
    assert_eq!(advice(MMAP_BASE + 1, P, 4), Advice::Answer(-EINVAL));
    assert_eq!(advice(MMAP_BASE, P, 4), Advice::Discard);
    for hint in [0, 1, 2, 3, 5, 6, 8, 9, 10, 14, 24] {
        assert_eq!(advice(MMAP_BASE, P, hint), Advice::Answer(0), "{hint}");
    }
    for bad in [7, 25, 100, u64::MAX] {
        assert_eq!(advice(MMAP_BASE, P, bad), Advice::Answer(-EINVAL), "{bad}");
    }
}

#[test]
fn mremap_arguments_are_validated_as_the_kernel_did() {
    let old = MMAP_BASE;
    let r = remap_args(old, P + 1, 3 * P, wire::MREMAP_MAYMOVE, 0).unwrap();
    assert_eq!(
        (r.old_len, r.new_len, r.may_move, r.to),
        (2 * P, 3 * P, true, None)
    );
    assert_eq!(r.old_end(), old + 2 * P);
    assert_eq!(remap_args(0, P, P, 0, 0), Err(-EINVAL));
    assert_eq!(remap_args(old + 1, P, P, 0, 0), Err(-EINVAL));
    assert_eq!(remap_args(old, P, P, 8, 0), Err(-EINVAL));
    assert_eq!(
        remap_args(old, P, P, wire::MREMAP_FIXED, old + P),
        Err(-EINVAL)
    );
    assert_eq!(
        remap_args(old, P, P, wire::MREMAP_DONTUNMAP, 0),
        Err(-EINVAL)
    );
    let moving = wire::MREMAP_MAYMOVE | wire::MREMAP_FIXED;
    assert_eq!(remap_args(old, P, P, moving, 0), Err(-EINVAL));
    // The new range may not overlap the old one.
    assert_eq!(remap_args(old, 2 * P, 2 * P, moving, old + P), Err(-EINVAL));
    assert_eq!(
        remap_args(old, 2 * P, 2 * P, moving, old + 2 * P)
            .unwrap()
            .to,
        Some(old + 2 * P)
    );
    let keep = wire::MREMAP_MAYMOVE | wire::MREMAP_DONTUNMAP;
    assert_eq!(remap_args(old, P, 2 * P, keep, 0), Err(-EINVAL));
    assert!(remap_args(old, P, P, keep, 0).unwrap().keep_old);
    assert_eq!(remap_args(old, 0, P, wire::MREMAP_MAYMOVE, 0), Err(-EINVAL));
    assert_eq!(remap_args(old, P, 0, wire::MREMAP_MAYMOVE, 0), Err(-EINVAL));
}

#[test]
fn reading_the_list_again_keeps_the_ranges_above_it() {
    let mut space = Space::<8>::new();
    space.occupy(MMAP_BASE, MMAP_BASE + P);
    space.occupy(STANDARD_BAND.0 - P, STANDARD_BAND.0 + P);
    space.occupy(WIDE_BAND.0, WIDE_BAND.0 + P);
    space.clear_below(STANDARD_BAND.0);
    assert_eq!(
        runs(&space),
        vec![
            (STANDARD_BAND.0, STANDARD_BAND.0 + P),
            (WIDE_BAND.0, WIDE_BAND.0 + P)
        ]
    );
}

// The wide layout's arena scenarios the Kernel's placement tests kept
// before stage B3 (V8's cage and PartitionAlloc's pools).
const GIB: u64 = 1 << 30;

fn reserve<const N: usize>(space: &mut Space<N>, hint: u64, len: u64) -> u64 {
    let want = Want {
        hint,
        len,
        private: true,
        reservation: true,
    };
    let spot = space
        .place(want)
        .unwrap_or_else(|| panic!("hint={hint:#x} len={len:#x}"));
    space.commit(spot, spot.start, len, want);
    spot.start
}

fn wide<const N: usize>() -> Space<N> {
    let mut space = Space::new();
    space.set_band(Band::Wide);
    space
}

#[test]
fn independent_large_private_reservations_keep_alignment() {
    let mut space = wide::<64>();
    let base = WIDE_BAND.0;
    space.occupy(base, base + 32 * GIB);
    space.occupy(base + 32 * GIB, base + 48 * GIB);
    let small = space.place(want(0, 8 * P)).unwrap();
    assert!(small.start < PRIMARY_END);
    space.commit(small, small.start, 8 * P, want(0, 8 * P));
    let cage = 16 * GIB;
    let start = reserve(&mut space, base, cage);
    assert_eq!(start % cage, 0);
    assert!(start >= base + 48 * GIB && start + cage <= WIDE_BAND.1);
}

#[test]
fn large_private_reservations_fit_after_randomized_arena_hints() {
    for core in [32, 64] {
        for slot in 32..112 {
            let mut space = wide::<64>();
            assert_eq!(reserve(&mut space, core * GIB, 32 * GIB), core * GIB);
            reserve(&mut space, slot * GIB + P, 16 * GIB);
            let heap = reserve(&mut space, WIDE_BAND.0, 16 * GIB);
            assert_eq!(heap % (16 * GIB), 0, "core={core} slot={slot}");
            reserve(&mut space, 1 << 46, 12 * GIB - P);
        }
    }
}

#[test]
fn temporary_aligned_reservation_can_be_trimmed() {
    const HALF: u64 = 16 * GIB;
    const FULL: u64 = 2 * HALF;
    for core in [32, 64, 96] {
        for metadata in [32, 48, 64, 80, 96, 112] {
            if (core..core + 32).contains(&metadata) {
                continue;
            }
            let mut space = wide::<64>();
            assert_eq!(reserve(&mut space, core * GIB, FULL), core * GIB);
            assert_eq!(reserve(&mut space, metadata * GIB, HALF), metadata * GIB);
            let temporary = reserve(&mut space, 0x44_0000_0000, FULL);
            assert_eq!(temporary % FULL, 0);
            assert!(temporary + FULL <= WIDE_BAND.1);
            assert!(space.release(temporary, temporary + HALF));
            assert!(space.free(temporary, temporary + HALF));
            assert!(!space.free(temporary + HALF, temporary + FULL));
            reserve(&mut space, 1 << 46, 12 * GIB - P);
        }
    }
}

#[test]
fn three_allocators_can_release_then_reclaim_aligned_subranges() {
    const ARENA: u64 = 32 * GIB;
    let mut space = wide::<64>();
    let mut live = Vec::new();
    for _ in 0..3 {
        // A double-sized alignment probe is released in full. Reclaim
        // only the aligned interior and allocate metadata separately.
        let start = reserve(&mut space, 0, 2 * ARENA);
        assert!(space.release(start, start + 2 * ARENA));
        let aligned = start.next_multiple_of(ARENA);
        assert_eq!(reserve(&mut space, aligned, ARENA), aligned);
        let metadata = reserve(&mut space, 0, ARENA / 2);
        live.extend([(aligned, ARENA), (metadata, ARENA / 2)]);
    }
    live.sort_unstable();
    assert!(live.windows(2).all(|s| s[0].0 + s[0].1 <= s[1].0));
    for (start, length) in live {
        assert!(start >= WIDE_BAND.0 && start + length <= WIDE_BAND.1);
        assert!(!space.free(start, start + length));
        assert!(space.release(start, start + length));
    }
    assert!(space.free(WIDE_BAND.0, WIDE_BAND.1));
}

#[test]
fn a_large_arena_can_use_the_only_unaligned_span() {
    let mut space = wide::<64>();
    let length = 16 * GIB;
    let gap = WIDE_BAND.0 + P;
    let end = gap + length;
    space.occupy(WIDE_BAND.0, gap);
    space.occupy(end, WIDE_BAND.1);
    assert_eq!(reserve(&mut space, gap, length), gap);
}
