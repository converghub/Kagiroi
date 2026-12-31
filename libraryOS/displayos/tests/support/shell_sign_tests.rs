//! The pixels laid over the windows (`ui::shell::pixels`) and the signs of
//! programs (`ui::shell::sign`).

use super::shell::{Image, Place, SIGN_MAX_BYTES, SIGN_MAX_PARTS, Sign, reduced};

#[test]
fn what_is_laid_over_keeps_its_strength() {
    let one = |px: u32| Image {
        w: 1,
        h: 1,
        px: vec![px],
    };
    let over = |under: u32, own: u32, strength: f32| {
        let mut out = one(under);
        out.image(&one(own), 0, 0, strength);
        out.px[0]
    };
    assert_eq!(over(0, 0, 1.0), 0);
    assert_eq!(over(0xFF10_2030, 0, 1.0), 0xFF10_2030);
    assert_eq!(over(0xFF10_2030, 0xFFAA_BBCC, 1.0), 0xFFAA_BBCC);
    // Every channel stays at or below the strength, whatever is laid.
    for step in 0..=256 {
        let strength = step as f32 / 256.0;
        let whole = Place::new(-4.0, -4.0, 9.0, 9.0);
        let mut px = one(0xFFFF_FFFF);
        px.round(whole, 0.0, |_| ([255; 3], strength));
        assert!(px.px[0] >> 24 >= 254, "{step}: {:08x}", px.px[0]);
        for px in [over(0, 0xFFFF_FFFF, strength), {
            let mut px = one(0);
            px.round(whole, 0.0, |_| ([255; 3], strength));
            px.px[0]
        }] {
            let [b, g, r, alpha] = px.to_le_bytes();
            assert!(r <= alpha && g <= alpha && b <= alpha);
        }
    }
}

#[test]
fn a_round_place_is_full_inside_and_empty_outside() {
    let mut image = Image::new(40, 30);
    image.round(Place::new(4.0, 4.0, 32.0, 22.0), 8.0, |_| ([200; 3], 1.0));
    let at = |x: usize, y: usize| image.px[y * 40 + x] >> 24;
    assert_eq!(at(20, 15), 255);
    assert_eq!(at(4, 4), 0, "the corner is round");
    assert_eq!(at(3, 15), 0);
    assert_eq!(at(4, 15), 255);
    assert_eq!(at(20, 25), 255);
    assert_eq!(at(20, 26), 0);
    let mut shadow = Image::new(40, 30);
    shadow.shadow(Place::new(8.0, 8.0, 24.0, 12.0), 4.0, (0.0, 2.0), 6.0, 0.5);
    assert_eq!(shadow.px[14 * 40 + 20], 0, "nothing falls under it");
    assert!(shadow.px[21 * 40 + 20] >> 24 > shadow.px[25 * 40 + 20] >> 24);
}

#[test]
fn an_image_shown_at_its_own_size_is_itself() {
    let mut one = Image::new(9, 7);
    for (at, px) in one.px.iter_mut().enumerate() {
        *px = 0xFF00_0000 | at as u32 * 3;
    }
    let mut out = Image::new(20, 20);
    out.image_at(&one, Place::new(5.0, 6.0, 9.0, 7.0), 1.0);
    for y in 0..7 {
        for x in 0..9 {
            assert_eq!(out.px[(y + 6) * 20 + x + 5], one.px[y * 9 + x]);
        }
    }
    // Twice as large, an even image stays even inside.
    let mut even = Image::new(8, 8);
    even.px.fill(0xFF40_8020);
    let mut out = Image::new(20, 20);
    out.image_at(&even, Place::new(2.0, 2.0, 16.0, 16.0), 1.0);
    assert_eq!(out.px[10 * 20 + 10], 0xFF40_8020);
}

#[test]
fn a_reduced_window_keeps_its_colors() {
    let px: Vec<u32> = (0..64 * 48)
        .map(|at| {
            if at % 64 < 32 {
                0x0010_2030
            } else {
                0x00F0_E0D0
            }
        })
        .collect();
    let small = reduced(&px, 64, (64, 48), (16, 12));
    assert_eq!(small.px[6 * 16 + 2], 0xFF10_2030);
    assert_eq!(small.px[6 * 16 + 13], 0xFFF0_E0D0);
    // Rows that are missing leave nothing behind.
    assert_eq!(reduced(&[], 64, (64, 48), (4, 3)).px, vec![0; 12]);
}

const ONE: &str = "kagiroi-sign-v1\ntone 9a85ff\n\nfill 1 M4 4L20 4L20 20L4 20Z\n";

#[test]
fn a_square_covers_exactly_its_pixels() {
    let sign = Sign::parse(ONE).unwrap();
    let mut out = Image::new(24, 24);
    sign.paint(&mut out, 0.0, 0.0, 24.0, &[]);
    for y in 0..24 {
        for x in 0..24 {
            let inside = (4..20).contains(&x) && (4..20).contains(&y);
            let strong = out.px[y * 24 + x] >> 24;
            assert_eq!(strong, if inside { 255 } else { 0 }, "{x},{y}");
        }
    }
}

#[test]
fn the_cover_of_a_slanted_shape_is_its_area() {
    // A triangle, half of a square of 16.
    let sign = Sign::parse("kagiroi-sign-v1\nfill 1 M4 4L20 4L4 20Z").unwrap();
    for side in [24.0, 57.0, 101.0] {
        let mut out = Image::new(110, 110);
        sign.paint(&mut out, 2.3, 1.7, side, &[]);
        let sum: f32 = out.px.iter().map(|px| (px >> 24) as f32 / 255.0).sum();
        let area = 128.0 * (side / 24.0) * (side / 24.0);
        assert!(
            (sum - area).abs() < area * 0.015,
            "{side}: {sum} for {area}"
        );
    }
}

#[test]
fn a_part_moves_with_its_amount() {
    let text = "kagiroi-sign-v1\nfill 1 M4 4L8 4L8 8L4 8Z\n to 10 0 1 1 0\n wait 40\n show .5 1";
    let sign = Sign::parse(text).unwrap();
    assert_eq!((sign.parts(), sign.wait_ms(0)), (1, 40));
    assert!(!sign.is_still());
    let seen = |amount: f32| {
        let mut out = Image::new(24, 24);
        sign.paint(&mut out, 0.0, 0.0, 24.0, &[amount]);
        (out.px[5 * 24 + 5] >> 24, out.px[5 * 24 + 15] >> 24)
    };
    assert_eq!(seen(0.0), (127, 0));
    assert_eq!(seen(1.0), (0, 255));
}

#[test]
fn what_is_not_a_sign_is_refused() {
    for bad in [
        "",
        "kagiroi-sign-v2\nfill 1 M0 0L1 1",
        "kagiroi-sign-v1",
        "kagiroi-sign-v1\ntone 9a85f\nfill 1 M0 0L1 1",
        "kagiroi-sign-v1\nfill 4 M0 0L1 1",
        "kagiroi-sign-v1\nfill 1 L1 1",
        "kagiroi-sign-v1\nfill 1 M0 0A1 1 0 0 1 2 2",
        "kagiroi-sign-v1\nfill 1 M0 0L1",
        "kagiroi-sign-v1\nfill 1 M0 0L1 nan",
        "kagiroi-sign-v1\nlift",
        "kagiroi-sign-v1\nfill 1 M0 0L1 1\n spin 3",
    ] {
        assert_eq!(Sign::parse(bad), None, "{bad:?}");
    }
    let many = format!(
        "kagiroi-sign-v1\n{}",
        "fill 1 M0 0L1 1\n".repeat(SIGN_MAX_PARTS + 1)
    );
    assert_eq!(Sign::parse(&many), None);
    let long = format!("{ONE}{}", " ".repeat(SIGN_MAX_BYTES));
    assert_eq!(Sign::parse(&long), None);
}

#[test]
fn a_sign_off_the_image_paints_nothing_and_does_not_fail() {
    let sign = Sign::parse(ONE).unwrap();
    for (x, y) in [(-500.0, 0.0), (0.0, 900.0), (-10.0, -10.0), (20.0, 20.0)] {
        let mut out = Image::new(24, 24);
        sign.paint(&mut out, x, y, 24.0, &[0.5]);
    }
}
