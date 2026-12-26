//! Composite a client onto another window and inspect the resulting pixels.
use std::cell::RefCell;

thread_local! { static SCREEN: RefCell<[u32; 256]> = const { RefCell::new([0; 256]) }; }

mod drivers {
    pub mod framebuffer {
        use crate::SCREEN;
        #[derive(Clone, Copy)]
        pub struct ClipRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
        pub fn fb_size() -> Option<(usize, usize)> {
            Some((16, 16))
        }
        pub fn fill_rect_bg(x: i32, y: i32, w: i32, h: i32) {
            SCREEN.with_borrow_mut(|s| {
                for row in y..y + h {
                    for col in x..x + w {
                        s[(row * 16 + col) as usize] = 0;
                    }
                }
            });
        }
        pub fn blit_argb8888_opaque(
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: &[u32],
            stride: usize,
        ) -> bool {
            SCREEN.with_borrow_mut(|s| {
                for row in 0..h as usize {
                    let to = (y as usize + row) * 16 + x as usize;
                    let from = row * stride;
                    s[to..to + w as usize].copy_from_slice(&src[from..from + w as usize]);
                }
            });
            true
        }
        pub fn blit_premultiplied_argb8888(
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: &[u32],
            stride: usize,
        ) {
            SCREEN.with_borrow_mut(|s| {
                for row in 0..h as usize {
                    for col in 0..w as usize {
                        let i = (y as usize + row) * 16 + x as usize + col;
                        let fg = src[row * stride + col];
                        let rest = 255 - (fg >> 24);
                        let bg = s[i];
                        let ch = |k: u32| {
                            (((fg >> k) & 255) + (((bg >> k) & 255) * rest + 127) / 255) << k
                        };
                        s[i] = 0xff000000 | ch(16) | ch(8) | ch(0);
                    }
                }
            });
        }
        pub fn blit_rgba8888(x: i32, y: i32, w: i32, h: i32, src: &[u32], stride: usize) {
            SCREEN.with_borrow_mut(|s| {
                for row in 0..h as usize {
                    for col in 0..w as usize {
                        let i = (y as usize + row) * 16 + x as usize + col;
                        let fg = src[row * stride + col];
                        let a = fg >> 24;
                        let bg = s[i];
                        let ch = |k: u32| {
                            ((((fg >> k) & 255) * a + ((bg >> k) & 255) * (255 - a) + 127) / 255)
                                << k
                        };
                        s[i] = 0xff000000 | ch(16) | ch(8) | ch(0);
                    }
                }
            });
        }
    }
}
#[path = "../src/ui/gpu/composite.rs"]
mod composite;
use composite::{CompositeLayer, RoundedClip};
use drivers::framebuffer::ClipRect;

#[test]
fn rounded_client_exposes_the_actual_lower_layer_on_full_and_partial_redraws() {
    let floor = [0xffff0000; 256];
    let client = [0x000000ff; 100]; // XRGB padding can be zero.
    let window = ClipRect {
        x: 3,
        y: 3,
        w: 10,
        h: 10,
    };
    let layers = [
        CompositeLayer {
            ptr: floor.as_ptr(),
            stride_px: 16,
            src_w: 16,
            src_h: 16,
            dst_w: 16,
            dst_h: 16,
            ..CompositeLayer::default()
        },
        CompositeLayer {
            ptr: client.as_ptr(),
            stride_px: 10,
            src_w: 10,
            src_h: 10,
            dst_x: 3,
            dst_y: 3,
            dst_w: 10,
            dst_h: 10,
            z: 1,
            rounding: Some(RoundedClip {
                bounds: window,
                radius: 4,
            }),
            ..CompositeLayer::default()
        },
    ];
    composite::compose_layers(&layers, &[], true, 16);
    let pixels = SCREEN.with_borrow(|s| *s);
    assert_eq!(pixels[3 * 16 + 3], 0xffff0000);
    assert_eq!(pixels[3 * 16 + 12], 0xffff0000);
    assert_eq!(pixels[8 * 16 + 8] & 0xffffff, 0x0000ff);
    assert!((1..255).contains(&(pixels[3 * 16 + 5] & 255)));
    SCREEN.with_borrow_mut(|s| s[3 * 16 + 3..3 * 16 + 8].fill(0));
    composite::compose_layers(
        &layers,
        &[ClipRect {
            x: 3,
            y: 3,
            w: 5,
            h: 1,
        }],
        false,
        16,
    );
    assert_eq!(SCREEN.with_borrow(|s| *s), pixels);
}

#[test]
fn a_client_whose_margin_begins_off_the_screen_shows_the_right_pixels() {
    // A 12x12 buffer whose margin of 2 is clear, its window at the corner of
    // the screen: the layer keeps its own origin, two pixels outside.
    let floor = [0xffff0000; 256];
    let mut client = [0u32; 144];
    for y in 2..10 {
        for x in 2..10 {
            client[y * 12 + x] = 0xff00_0000 | (x as u32) << 8 | y as u32;
        }
    }
    let layers = [
        CompositeLayer {
            ptr: floor.as_ptr(),
            stride_px: 16,
            src_w: 16,
            src_h: 16,
            dst_w: 16,
            dst_h: 16,
            ..CompositeLayer::default()
        },
        CompositeLayer {
            ptr: client.as_ptr(),
            stride_px: 12,
            src_w: 12,
            src_h: 12,
            dst_x: -2,
            dst_y: -2,
            dst_w: 12,
            dst_h: 12,
            z: 1,
            alpha_mode: abi::gsp::GspAlphaMode::Premult as u32,
            ..CompositeLayer::default()
        },
    ];
    composite::compose_layers(&layers, &[], true, 16);
    let pixels = SCREEN.with_borrow(|s| *s);
    assert_eq!(pixels[0], 0xff00_0202);
    assert_eq!(pixels[7 * 16 + 7], 0xff00_0909);
    assert_eq!(pixels[8 * 16 + 8], 0xffff_0000, "the margin is clear");
}

#[test]
fn a_self_framed_client_over_a_framed_window_begins_a_band() {
    let mut cuts = [0usize; 8];
    // The shell's terminals alone, or a browser beneath them: one band.
    assert_eq!(
        composite::window_bands(&[(1, true), (2, true)], &mut cuts),
        0
    );
    assert_eq!(
        composite::window_bands(&[(1, false), (2, true), (3, true)], &mut cuts),
        0
    );
    // Four terminals and the browser in front, with its menu over it.
    let desk = [
        (1, true),
        (2, true),
        (3, true),
        (4, true),
        (5, false),
        (6, false),
    ];
    assert_eq!(composite::window_bands(&desk, &mut cuts), 1);
    assert_eq!(cuts[0], 4);
    // A terminal chosen again lies over the browser and is cut by nothing;
    // a second browser over it begins the next band.
    let mixed = [(1, true), (2, false), (3, true), (4, false)];
    assert_eq!(composite::window_bands(&mixed, &mut cuts), 2);
    assert_eq!(cuts[..2], [1, 3]);
    // Windows of one layer are not cut apart, and no cut is written past `out`.
    assert_eq!(
        composite::window_bands(&[(1, true), (1, false)], &mut cuts),
        0
    );
    assert_eq!(composite::window_bands(&mixed, &mut cuts[..1]), 1);
}

/// Draws a desktop as the CPU compositor does: band by band, the clients of
/// each and then the title bars of its framed windows (a row of `TITLE`,
/// never cut by a self-framed client above).
fn draw_desktop(
    layers: &[CompositeLayer],
    windows: &[(u32, bool)],
    titles: &[Option<ClipRect>],
    damage: &[ClipRect],
    banded: bool,
) {
    const TITLE: u32 = 0xff00_ff00;
    let mut cuts = [0usize; 8];
    let n = if banded {
        composite::window_bands(windows, &mut cuts)
    } else {
        0
    };
    for band in 0..=n {
        let start = if band == 0 { 0 } else { cuts[band - 1] };
        let end = if band == n { windows.len() } else { cuts[band] };
        composite::compose_layer_band(
            layers,
            damage,
            damage.is_empty(),
            16,
            if band == 0 { 0 } else { windows[start].0 },
            (band < n).then(|| windows[end].0),
        );
        for title in titles[start..end].iter().flatten() {
            SCREEN.with_borrow_mut(|s| {
                for y in title.y..title.y + title.h {
                    for x in title.x..title.x + title.w {
                        let hit = damage.is_empty()
                            || damage
                                .iter()
                                .any(|d| x >= d.x && x < d.x + d.w && y >= d.y && y < d.y + d.h);
                        if hit {
                            s[(y * 16 + x) as usize] = TITLE;
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn a_framed_window_beneath_a_self_framed_client_does_not_show_its_frame_through() {
    // A terminal (framed by the compositor, its title bar the row y = 4)
    // beneath a browser that draws its own frame. The browser's buffer keeps
    // a margin of one pixel for its shadow, half dark; the rest is opaque.
    let floor = [0xffff_0000u32; 256];
    let terminal = [0xff00_00ffu32; 100];
    let mut browser = [0x8000_0000u32; 100];
    for y in 1..9 {
        for x in 1..9 {
            browser[y * 10 + x] = 0xffff_ffff;
        }
    }
    let layer = |ptr: *const u32, side: usize, at: i32, z: u32, alpha_mode: u32| CompositeLayer {
        ptr,
        stride_px: side,
        src_w: side,
        src_h: side,
        dst_x: at,
        dst_y: at,
        dst_w: side as i32,
        dst_h: side as i32,
        z,
        alpha_mode,
        ..CompositeLayer::default()
    };
    let premult = abi::gsp::GspAlphaMode::Premult as u32;
    let layers = [
        layer(floor.as_ptr(), 16, 0, 0, 0),
        layer(terminal.as_ptr(), 10, 2, 1, 0),
        layer(browser.as_ptr(), 10, 4, 2, premult),
    ];
    let windows = [(1, true), (2, false)];
    let titles = [
        Some(ClipRect {
            x: 2,
            y: 4,
            w: 10,
            h: 1,
        }),
        None,
    ];

    SCREEN.with_borrow_mut(|s| s.fill(0));
    draw_desktop(&layers, &windows, &titles, &[], true);
    let pixels = SCREEN.with_borrow(|s| *s);
    assert_eq!(
        pixels[4 * 16 + 3],
        0xff00_ff00,
        "the title bar left of the browser"
    );
    assert_eq!(pixels[5 * 16 + 6], 0xffff_ffff, "the browser");
    // The browser's shadow lies over the title bar, once.
    assert_eq!(pixels[4 * 16 + 6], 0xff00_7f00);
    // And over the terminal's client beneath the title bar.
    assert_eq!(pixels[6 * 16 + 4], 0xff00_007f);

    // A redraw of part of it leaves the same pixels.
    let damage = [ClipRect {
        x: 3,
        y: 3,
        w: 6,
        h: 4,
    }];
    draw_desktop(&layers, &windows, &titles, &damage, true);
    assert_eq!(SCREEN.with_borrow(|s| *s), pixels);

    // Drawn after every client, as it was, the title bar lies over the browser.
    draw_desktop(&layers, &windows, &titles, &[], false);
    assert_eq!(SCREEN.with_borrow(|s| s[4 * 16 + 6]), 0xff00_ff00);
}
