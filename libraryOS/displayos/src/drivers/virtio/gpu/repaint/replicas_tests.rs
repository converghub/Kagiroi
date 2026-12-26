const GENERATION: u64 = 0x7654_3210_fedc_ba98;
const N: usize = 85;
const WORDS: usize = 17;
const FILL: u32 = 0xfeed_face;

fn frame() -> [u32; N] {
    let mut pixels = [0; N];
    pixels[1..3].fill(1);
    pixels[3..84].fill(0x1234_56ab);
    pixels
}

fn encoded(generation: u64) -> [u32; N] {
    let mut vault = [FILL; N];
    assert_eq!(seal(&frame(), &mut vault, generation), Some(4));
    vault
}

fn rejected(vault: &[u32], generation: u64) {
    let mut pixels = [FILL; N];
    assert_eq!(restore(vault, generation, &mut pixels), None);
    assert_eq!(pixels, [FILL; N]);
}

#[test]
fn exact_layout_includes_the_last_pixel_and_zeroes_the_odd_tail() {
    let vault = encoded(GENERATION);
    let expected = [
        u32::from_le_bytes(*b"KGPX"),
        u32::from_le_bytes(*b"L001"),
        0xfedc_ba98,
        0x7654_3210,
        85,
        4,
        0,
        0,
        1,
        0,
        2,
        1,
        81,
        0x1234_56ab,
        1,
        0,
        0,
    ];
    for slot in vault.chunks_exact(WORDS) {
        assert_eq!(slot, expected.map(u32::to_le));
    }
    let mut pixels = [FILL; N];
    assert_eq!(restore(&vault, GENERATION, &mut pixels), Some(0));
    assert_eq!(pixels, frame());
}

#[test]
fn two_erasures_and_a_valid_wrong_colour_in_all_thirty_positions() {
    let pristine = encoded(GENERATION);
    let mut cases = 0;
    for left in 0..5 {
        for right in left + 1..5 {
            for bad in 0..5 {
                if bad == left || bad == right {
                    continue;
                }
                let mut vault = pristine;
                assert!(damage(&mut vault, GENERATION, [left, right], bad));
                let mut first = None;
                for (i, slot) in vault.chunks_exact(WORDS).enumerate() {
                    if i == left || i == right {
                        assert_eq!(slot, [0; WORDS]);
                    } else if i == bad {
                        let mut wrong = [0; WORDS];
                        wrong.copy_from_slice(&pristine[..WORDS]);
                        // XOR 1 would merge this run with the second.
                        wrong[9] = 2u32.to_le();
                        assert_eq!(slot, wrong);
                    } else {
                        first.get_or_insert(i);
                        assert_eq!(slot, &pristine[..WORDS]);
                    }
                }
                let mut pixels = [FILL; N];
                assert_eq!(restore(&vault, GENERATION, &mut pixels), first);
                assert_eq!(pixels, frame());
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 30);
}

#[test]
fn occupancy_and_majority_count_every_nonzero_vote_including_malformed_frames() {
    let good = encoded(GENERATION);
    let old = encoded(GENERATION ^ (1 << 55));
    // Exercise every ordering as well as every count, including cases
    // where cancellation leaves a candidate without majority support.
    for pattern in 0..1024 {
        let mut vault = [0; N];
        let mut live = 0;
        let mut count = 0;
        let mut first = None;
        for (i, slot) in vault.chunks_exact_mut(WORDS).enumerate() {
            match (pattern >> (2 * i)) & 3 {
                0 => continue,
                1 => {
                    slot.copy_from_slice(&good[..WORDS]);
                    first.get_or_insert(i);
                    count += 1;
                }
                2 => slot.copy_from_slice(&old[..WORDS]),
                _ => slot[WORDS - 1] = 1,
            }
            live += 1;
        }
        if live >= 3 && count > live / 2 {
            let mut pixels = [FILL; N];
            assert_eq!(restore(&vault, GENERATION, &mut pixels), first);
            assert_eq!(pixels, frame());
        } else {
            rejected(&vault, GENERATION);
        }
    }
}

#[test]
fn even_a_unanimous_malformed_frame_is_rejected_before_the_first_pixel() {
    for (index, value) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (3, 0),
        (4, 84),
        (5, 0),
        (5, 3),
        (5, 5),
        (5, u32::MAX),
        (6, 1),
        (7, 1),
        (8, 0),
        (9, 1),
        (12, 80),
        (12, 82),
        (14, u32::MAX),
        (15, 0x1234_56ab),
        (16, 1),
    ] {
        let mut vault = encoded(GENERATION);
        for slot in vault.chunks_exact_mut(WORDS) {
            slot[index] = value.to_le();
        }
        rejected(&vault, GENERATION);
        let unchanged = vault;
        assert!(!damage(&mut vault, GENERATION, [0, 1], 2));
        assert_eq!(vault, unchanged);
    }
    // Total length alone must not allow a zero run.
    let mut vault = encoded(GENERATION);
    for slot in vault.chunks_exact_mut(WORDS) {
        slot[8] = 0;
        slot[10] = 3u32.to_le();
    }
    rejected(&vault, GENERATION);
}

#[test]
fn one_run_fits_the_smallest_slot_and_an_extra_run_preserves_the_old_frame() {
    let mut vault = [FILL; 50];
    let mut pixels = [u32::MAX; 50];
    assert_eq!(seal(&pixels, &mut vault, u64::MAX), Some(1));
    let old = vault;
    pixels[49] = 0;
    assert_eq!(seal(&pixels, &mut vault, GENERATION), None);
    assert_eq!(vault, old);
    assert!(damage(&mut vault, u64::MAX, [4, 1], 2));
    assert_eq!(vault[2 * 10 + 9], (u32::MAX ^ 1).to_le());
    pixels.fill(0);
    assert_eq!(restore(&vault, u64::MAX, &mut pixels), Some(0));
    assert_eq!(pixels, [u32::MAX; 50]);
}

#[test]
fn bad_extents_wrong_generation_and_repeated_damage_leave_outputs_unchanged() {
    let mut vault = encoded(GENERATION);
    let old = vault;
    let mut pixels = [FILL; N];
    for n in [0, 1, 40, 45, 49, 51, 84] {
        assert_eq!(seal(&pixels[..n], &mut vault[..n], GENERATION), None);
        assert_eq!(restore(&vault[..n], GENERATION, &mut pixels[..n]), None);
        assert!(!damage(&mut vault[..n], GENERATION, [0, 1], 2));
    }
    assert_eq!(seal(&pixels[..80], &mut vault, GENERATION), None);
    assert_eq!(restore(&vault, GENERATION, &mut pixels[..80]), None);
    assert_eq!(pixels, [FILL; N]);
    for (erased, corrupt) in [([0, 0], 1), ([0, 1], 1), ([5, 1], 2), ([0, 1], usize::MAX)] {
        assert!(!damage(&mut vault, GENERATION, erased, corrupt));
    }
    rejected(&vault, GENERATION + 1);
    assert!(!damage(&mut vault, GENERATION + 1, [0, 1], 2));
    assert_eq!(vault, old);
    assert!(damage(&mut vault, GENERATION, [2, 3], 0));
    let damaged = vault;
    assert!(!damage(&mut vault, GENERATION, [1, 4], 3));
    assert_eq!(vault, damaged);
}
