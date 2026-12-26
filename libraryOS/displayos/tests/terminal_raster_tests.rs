//! Exercise the actual terminal fonts, geometry checks and both rasterizers.
#![allow(dead_code)]

#[path = "../src/ui/terminal/cell_bounds.rs"]
mod cell_bounds;
#[path = "../src/ui/terminal/marks.rs"]
mod marks;
#[path = "../src/ui/terminal/pixel_cell.rs"]
mod pixel_cell;
#[path = "../src/ui/text/vector_tests.rs"]
pub mod vector;
pub mod ui {
    pub mod text {
        pub use crate::vector;
    }
}

use pixel_cell::{COVERAGE_TRIAL, paint_variant};
const REFERENCE: usize = 5;
const PAD: u32 = 0x0bad_f00d;

#[test]
fn masks_recolor_like_the_original_on_every_pixel_and_leave_padding_alone() {
    let mut count = 0;
    for ch in (' '..='~').chain("✓日Ａ語歴→🦀".chars()) {
        for columns in 1..=2 {
            for i in 0u8..=31 {
                let fg = [i * 8, !i, i.wrapping_mul(91)];
                let bg = [!fg[2], fg[0], i];
                let mut a = [PAD; 25 * 18];
                let mut b = a;
                let paint = |arm, buf: &mut [u32]| {
                    paint_variant(arm, buf, 25, (3, 1), (9, 16), columns, 1, fg, bg, ch)
                };
                assert_eq!(paint(REFERENCE, &mut a), paint(COVERAGE_TRIAL, &mut b));
                assert_eq!(a, b, "{ch:?} columns={columns} palette={i}");
                assert!(b.iter().enumerate().all(|(n, &px)| {
                    let inside =
                        (1..17).contains(&(n / 25)) && (3..3 + 9 * columns).contains(&(n % 25));
                    inside == (px != PAD)
                }));
                count += 1;
            }
        }
    }
    println!("matched_cells={count}");
}

#[test]
fn scaled_clipped_and_partial_rows_keep_original_semantics() {
    for ch in ['W', '✓', '語'] {
        for (cell, scale, at, columns, len) in [
            ((9, 16), 1, (4, 0), 1, 32 * 16 - 3),
            ((9, 16), 1, (27, 0), 1, 32 * 16),
            ((9, 16), 1, (4, 1), 2, 32 * 16),
            ((8, 16), 1, (1, 0), 2, 32 * 16),
            ((18, 32), 2, (1, 0), 1, 32 * 32),
            ((9, 16), 1, (0, 0), usize::MAX, 32 * 16),
        ] {
            let mut a = vec![PAD; len];
            let mut b = a.clone();
            let paint = |arm, buf: &mut [u32]| {
                paint_variant(arm, buf, 32, at, cell, columns, scale, [255; 3], [0; 3], ch)
            };
            assert_eq!(paint(REFERENCE, &mut a), paint(COVERAGE_TRIAL, &mut b));
            assert_eq!(a, b, "{ch:?} cell={cell:?} at={at:?}");
        }
    }
}
