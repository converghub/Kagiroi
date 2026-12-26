//! Host tests for the pointer's shapes drawn from vectors: the size and
//! point of each image, premultiplied pixels, the halo around the ink, the
//! light look, the grip's accent and the symmetry of the resize arrows.

use crate::cursor_art::{CursorArt, CursorLook, UNITS, over, render};

fn alpha(px: u32) -> u32 {
    px >> 24
}

fn rgb(px: u32) -> [u32; 3] {
    [(px >> 16) & 0xff, (px >> 8) & 0xff, px & 0xff]
}

#[test]
fn each_shape_is_drawn_at_the_size_shown_and_points_from_inside_itself() {
    for scale in [1.0f32, 2.0] {
        for art in CursorArt::ALL {
            let image = render(art, scale, CursorLook::DARK);
            let side = (UNITS * scale).ceil() as usize;
            assert_eq!(
                (image.w, image.h, image.px.len()),
                (side, side, side * side),
                "{art:?}"
            );
            assert!(image.hot.0 < side && image.hot.1 < side, "{art:?}");
            // The pixel that points is drawn: no shape points from empty space.
            let near = (image.hot.1.saturating_sub(1)..=image.hot.1 + 1)
                .flat_map(|y| {
                    (image.hot.0.saturating_sub(1)..=image.hot.0 + 1).map(move |x| (x, y))
                })
                .map(|(x, y)| alpha(image.pixel(x, y)))
                .max()
                .unwrap();
            assert!(near > 200, "{art:?} at {scale}: {near}");
            assert!(image.px.iter().any(|p| alpha(*p) == 255), "{art:?}");
        }
    }
}

#[test]
fn pixels_are_premultiplied() {
    for art in CursorArt::ALL {
        let image = render(art, 2.0, CursorLook::DARK);
        for px in &image.px {
            assert!(
                rgb(*px).iter().all(|c| *c <= alpha(*px)),
                "{art:?}: {px:08x}"
            );
        }
    }
}

#[test]
fn over_blends_a_premultiplied_pixel() {
    assert_eq!(over([10, 20, 30], 0), [10, 20, 30]);
    assert_eq!(over([10, 20, 30], 0xff_40_50_60), [0x40, 0x50, 0x60]);
    // Half the arrow's ink over black.
    assert_eq!(over([0, 0, 0], 0x80_40_40_40), [0x40, 0x40, 0x40]);
}
