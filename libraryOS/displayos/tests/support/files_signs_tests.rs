//! The small signs of the files window (`ui::files::signs`): they keep to
//! their squares, and a motion leaves nothing behind.

use super::signs::{Ink, Sign, draw};
use crate::ui::shell::{Image, Place};
use core::ops::Range;

const INK: Ink = Ink {
    line: [0xED, 0xED, 0xEF],
    strength: 1.0,
    tone: [0x7A, 0xA8, 0xFF],
    lit: 1.0,
};
/// The side of the images the signs are drawn on.
const SIDE: usize = 64;

fn square(x: f32, y: f32, side: f32) -> Place {
    Place::new(x, y, side, side)
}

fn drawn(sign: Sign, at: Place, ink: Ink, moved_ms: Option<u32>) -> Image {
    let mut out = Image::new(SIDE, SIDE);
    draw(&mut out, sign, at, ink, moved_ms);
    out
}

/// Moments of a motion, the first and the last among them.
fn moments(sign: Sign) -> impl Iterator<Item = u32> {
    (0..=20).map(move |step| sign.motion_ms() * step / 20)
}

/// How strong each pixel is.
fn strengths(image: &Image) -> impl Iterator<Item = u8> {
    image.px.iter().map(|px| (px >> 24) as u8)
}

/// How far two images are apart, pixel by pixel.
fn apart(one: &Image, other: &Image) -> impl Iterator<Item = u8> {
    strengths(one)
        .zip(strengths(other))
        .map(|(a, b)| a.abs_diff(b))
}

#[test]
fn every_sign_is_listed_once_and_looks_like_no_other() {
    let all = Sign::ALL;
    assert!(
        all.iter()
            .enumerate()
            .all(|(at, sign)| *sign as usize == at)
    );
    assert_eq!(all.len(), Sign::Close as usize + 1);
    let small = |sign: &Sign| drawn(*sign, square(4.0, 4.0, 20.0), INK, None);
    let images: Vec<Image> = all.iter().map(small).collect();
    for (at, one) in images.iter().enumerate() {
        for (other, sign) in images[..at].iter().zip(all) {
            let pixels = apart(one, other).filter(|by| *by > 100).count();
            assert!(pixels > 8, "{sign:?} and {:?}: {pixels}", all[at]);
        }
    }
}

#[test]
fn a_sign_keeps_to_its_square() {
    let within = |sign: Sign, moved_ms: Option<u32>, across: Range<usize>, down: Range<usize>| {
        let image = drawn(sign, square(11.3, 12.6, 40.0), INK, moved_ms);
        for (at, strength) in strengths(&image).enumerate() {
            let inside = across.contains(&(at % SIDE)) && down.contains(&(at / SIDE));
            assert!(inside || strength == 0, "{sign:?}, {moved_ms:?}: {at}");
        }
        image
    };
    for &sign in Sign::ALL {
        for ms in moments(sign) {
            within(sign, Some(ms), 11..52, 12..53);
        }
        // At rest it stands clear of the edge: nothing of it is cut off.
        let rest = within(sign, None, 13..50, 14..51);
        let strong = strengths(&rest).filter(|by| *by > 200).count();
        assert!(strong > 20, "{sign:?}: {strong}");
    }
}

#[test]
fn a_sign_lies_in_the_middle_of_its_square() {
    for sign in [Sign::Grid, Sign::Cross, Sign::Min, Sign::Max, Sign::Close] {
        let image = drawn(sign, square(4.25, 5.5, 48.0), INK, None);
        let (mut all, mut x, mut y) = (0.0, 0.0, 0.0);
        for (at, strength) in strengths(&image).enumerate() {
            let by = f32::from(strength) / 255.0;
            all += by;
            x += by * ((at % SIDE) as f32 + 0.5);
            y += by * ((at / SIDE) as f32 + 0.5);
        }
        let (x, y) = (x / all, y / all);
        let off = (x - 28.25).abs().max((y - 29.5).abs());
        assert!(off < 0.05, "{sign:?}: {x}, {y}");
        if sign == Sign::Min {
            // Ten long, one and a half thick and round at its ends, on a
            // square twice as large.
            let whole = (10.0 * 1.5 + core::f32::consts::PI * 0.75 * 0.75) * 4.0;
            assert!((all / whole - 1.0).abs() < 0.03, "{all} of {whole}");
        }
    }
}

#[test]
fn a_motion_begins_and_ends_at_rest() {
    for &sign in Sign::ALL {
        let shot = |moved_ms| drawn(sign, square(12.0, 12.0, 40.0), INK, moved_ms);
        let (rest, end) = (shot(None), sign.motion_ms());
        assert!((300..=1200).contains(&end), "{sign:?}: {end}");
        assert!(shot(Some(end)).px == rest.px, "{sign:?}");
        assert!(shot(Some(u32::MAX)).px == rest.px, "{sign:?}");
        let near = |ms| apart(&shot(Some(ms)), &rest).max() < Some(64);
        assert!(near(end - 1), "{sign:?} jumps at the end");
        assert!(moments(sign).any(|ms| !near(ms)), "{sign:?} stands still");
        if sign == Sign::Check {
            // It is drawn from nothing.
            assert!(shot(Some(0)).px.iter().all(|px| *px == 0));
        } else {
            assert!(shot(Some(0)).px == rest.px, "{sign:?}");
            assert!(near(1), "{sign:?} jumps as it sets out");
        }
    }
}

#[test]
fn a_sign_moved_by_whole_pixels_has_the_same_pixels() {
    for &sign in Sign::ALL {
        for moved_ms in [None, Some(sign.motion_ms() / 4)] {
            let one = drawn(sign, square(2.25, 3.5, 33.0), INK, moved_ms);
            // The second is partly beside the image.
            let other = drawn(sign, square(40.25, -6.5, 33.0), INK, moved_ms);
            for y in 0..SIDE - 10 {
                let row = |image: &Image, x: usize, y: usize| {
                    image.px[y * SIDE + x..][..SIDE - 38].to_vec()
                };
                assert_eq!(row(&one, 0, y + 10), row(&other, 38, y), "{sign:?}");
            }
        }
    }
    // Quite beside the image, or nowhere: nothing is drawn.
    let far = [
        (-40.0, 0.0, 40.0),
        (0.0, 64.0, 40.0),
        (1e12, 0.0, 40.0),
        (f32::NAN, 0.0, 40.0),
        (0.0, 0.0, 0.0),
        (0.0, 0.0, f32::NAN),
    ];
    for (x, y, side) in far {
        let image = drawn(Sign::Home, square(x, y, side), INK, None);
        assert!(image.px.iter().all(|px| *px == 0), "{x}, {y}, {side}");
    }
}

#[test]
fn a_faint_sign_is_nowhere_stronger_than_its_ink() {
    let lines = Ink {
        strength: 0.5,
        lit: 0.0,
        ..INK
    };
    let core = Ink {
        strength: 0.0,
        lit: 0.5,
        ..INK
    };
    for &sign in Sign::ALL {
        for moved_ms in moments(sign).map(Some).chain([None]) {
            for ink in [lines, core] {
                let image = drawn(sign, square(12.4, 12.4, 40.0), ink, moved_ms);
                let most = strengths(&image).max().unwrap();
                assert!(most <= 128, "{sign:?}, {moved_ms:?}: {most}");
            }
        }
        let image = drawn(sign, square(12.0, 12.0, 40.0), lines, None);
        assert!(strengths(&image).max() >= Some(126), "{sign:?}");
    }
}

/// Every sign at rest in three sizes, and ten moments of its motion, for a
/// look with the eyes.
#[test]
#[ignore]
fn signs_preview() {
    let Ok(out) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let mut sheet = Image::new(1650, 1110);
    sheet.px.fill(0xFF17_171A);
    for (at, &sign) in Sign::ALL.iter().enumerate() {
        let (col, row, n) = ((at % 11) as f32, (at / 11) as f32, at as f32);
        let mut put = |x: f32, y: f32, side: f32, moved_ms: Option<u32>| {
            draw(&mut sheet, sign, square(x, y, side), INK, moved_ms);
        };
        put(col * 150.0 + 3.0, row * 150.0 + 3.0, 144.0, None);
        put(n * 50.0 + 5.0, 455.0, 40.0, None);
        put(n * 50.0 + 15.0, 505.0, 20.0, None);
        for step in 0..10 {
            let x = row * 550.0 + step as f32 * 53.0 + 10.0;
            let ms = sign.motion_ms() * step / 14;
            put(x, col * 52.0 + 536.0, 44.0, Some(ms));
        }
    }
    let mut bytes = format!("P6\n{} {}\n255\n", sheet.w, sheet.h).into_bytes();
    for px in &sheet.px {
        bytes.extend_from_slice(&px.to_be_bytes()[1..]);
    }
    std::fs::write(format!("{out}_files_signs.ppm"), bytes).unwrap();
}
