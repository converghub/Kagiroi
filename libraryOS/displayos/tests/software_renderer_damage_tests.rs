//! Exercise the production CPU renderer against a deterministic framebuffer.
//! This is a host regression, not a guest input or scanout witness.

use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    CopyFull,
    CopyDamage(Vec<drivers::framebuffer::ClipRect>),
    FlushFull,
    FlushDamage(Vec<drivers::framebuffer::ClipRect>),
    Present(Vec<drivers::framebuffer::ClipRect>),
}

struct Framebuffer {
    shadow_enabled: bool,
    output_active: bool,
    copy_ok: bool,
    output_ok: bool,
    size: Option<(usize, usize)>,
    shadow: [u32; 16],
    scanout: [u32; 16],
    events: Vec<Event>,
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self {
            shadow_enabled: true,
            output_active: false,
            copy_ok: true,
            output_ok: true,
            size: Some((4, 4)),
            shadow: std::array::from_fn(|i| i as u32 + 1),
            scanout: [0; 16],
            events: Vec::new(),
        }
    }
}

thread_local! {
    static FRAMEBUFFER: RefCell<Framebuffer> = RefCell::new(Framebuffer::default());
}

fn with_fb<R>(f: impl FnOnce(&mut Framebuffer) -> R) -> R {
    FRAMEBUFFER.with(|fb| f(&mut fb.borrow_mut()))
}

pub mod drivers {
    #[allow(dead_code)]
    pub mod keyboard {
        use core::sync::atomic::AtomicUsize;

        include!("../src/drivers/input/keyboard_parts/key_event_types.rs");

        std::thread_local! { pub static SHIFT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn shift_is_held() -> bool {
            SHIFT.get()
        }
    }

    pub mod framebuffer {
        use crate::{Event, with_fb};

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct ClipRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }

        pub fn shadow_enabled() -> bool {
            with_fb(|fb| fb.shadow_enabled)
        }

        pub fn fb_size() -> Option<(usize, usize)> {
            with_fb(|fb| fb.size)
        }

        pub fn fill_rect_rgb(x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
            let pixel = u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]);
            with_fb(|fb| {
                for cy in 0..4 {
                    for cx in 0..4 {
                        if cx >= x && cx < x + w && cy >= y && cy < y + h {
                            fb.shadow[cy as usize * 4 + cx as usize] = pixel;
                        }
                    }
                }
            });
        }

        pub fn blit_full_to_scanout() -> bool {
            with_fb(|fb| {
                fb.events.push(Event::CopyFull);
                if fb.copy_ok {
                    fb.scanout = fb.shadow;
                }
                fb.copy_ok
            })
        }

        pub fn blit_damage_to_scanout(rects: &[ClipRect]) -> bool {
            with_fb(|fb| {
                fb.events.push(Event::CopyDamage(rects.to_vec()));
                if !fb.copy_ok {
                    return false;
                }
                for r in rects {
                    for y in 0..4 {
                        for x in 0..4 {
                            if x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h {
                                let i = y as usize * 4 + x as usize;
                                fb.scanout[i] = fb.shadow[i];
                            }
                        }
                    }
                }
                true
            })
        }

        pub fn flush_scanout_writes() {
            with_fb(|fb| fb.events.push(Event::FlushFull));
        }

        pub fn flush_scanout_writes_rects(rects: &[ClipRect]) {
            with_fb(|fb| fb.events.push(Event::FlushDamage(rects.to_vec())));
        }
    }

    pub mod virtio_gpu {
        pub fn is_healthy() -> bool {
            crate::with_fb(|fb| fb.output_active && fb.output_ok)
        }
        pub fn is_active() -> bool {
            crate::with_fb(|fb| fb.output_active)
        }
    }
}

pub mod gsp {
    pub fn present_damage(rects: &[crate::drivers::framebuffer::ClipRect]) -> bool {
        crate::with_fb(|fb| {
            fb.events.push(crate::Event::Present(rects.to_vec()));
            fb.output_ok
        })
    }
}

pub mod ui {
    pub mod client_seat {
        std::thread_local! {
            pub static TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            pub static COMPOSING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        pub fn takes_keys() -> bool {
            TAKES.get()
        }
        pub fn composes_with(key: &crate::drivers::keyboard::KeyEvent) -> bool {
            matches!(key, crate::drivers::keyboard::KeyEvent::F7) && COMPOSING.get()
        }
    }
    pub mod shell_palette {
        std::thread_local! { pub static CITY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn city_has_keyboard() -> bool {
            CITY.get()
        }
        std::thread_local! { pub static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn is_open() -> bool {
            OPEN.get()
        }
    }
    pub mod shell_menu {
        std::thread_local! { pub static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn is_open() -> bool {
            OPEN.get()
        }
    }
    pub mod shell_overview {
        std::thread_local! { pub static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn is_open() -> bool {
            OPEN.get()
        }
    }
    pub mod shell_welcome {
        std::thread_local! { pub static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn is_open() -> bool {
            OPEN.get()
        }
    }
    pub mod window_keys {
        std::thread_local! { pub static ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn is_active() -> bool {
            ACTIVE.get()
        }
    }
    /// The Memo window as the router sees it: whether it has the keyboard,
    /// and the keys it was given.
    pub mod memo {
        use crate::drivers::keyboard::KeyEvent;
        use std::cell::{Cell, RefCell};

        std::thread_local! {
            pub static KEYBOARD: Cell<bool> = const { Cell::new(false) };
            pub static COMPOSING: Cell<bool> = const { Cell::new(false) };
            pub static TAKEN: RefCell<Vec<KeyEvent>> = const { RefCell::new(Vec::new()) };
            pub static LAST_SHIFT: Cell<bool> = const { Cell::new(false) };
        }

        pub fn has_keyboard() -> bool {
            KEYBOARD.get()
        }

        pub fn composes_with(key: &KeyEvent) -> bool {
            matches!(key, KeyEvent::F7) && COMPOSING.get()
        }

        pub fn take_key(key: KeyEvent, shift: bool) {
            LAST_SHIFT.set(shift);
            TAKEN.with(|taken| taken.borrow_mut().push(key));
        }
    }
    /// The window of the files, in the same way.
    pub mod files {
        use crate::drivers::keyboard::KeyEvent;
        use std::cell::{Cell, RefCell};

        std::thread_local! {
            pub static KEYBOARD: Cell<bool> = const { Cell::new(false) };
            pub static TAKEN: RefCell<Vec<KeyEvent>> = const { RefCell::new(Vec::new()) };
        }

        pub fn has_keyboard() -> bool {
            KEYBOARD.get()
        }

        pub fn composes_with(key: &KeyEvent) -> bool {
            matches!(key, KeyEvent::F2)
        }

        pub fn take_key(key: KeyEvent, _shift: bool) {
            TAKEN.with(|taken| taken.borrow_mut().push(key));
        }
    }
    pub mod compositor {
        use std::cell::RefCell;

        std::thread_local! { pub static FROM_OWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        pub fn city_from_own_window() -> bool {
            FROM_OWN.get()
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum SurfaceState {
            Active,
            Inactive,
        }

        #[derive(Clone, Copy, Default)]
        pub struct SurfaceFlags(u32);

        impl SurfaceFlags {
            pub const SECURE: Self = Self(1);

            pub fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }
        }

        #[derive(Clone, Copy)]
        pub struct SurfaceInput {
            pub ring_uva: usize,
            pub capacity: u32,
        }

        #[derive(Clone, Copy)]
        pub struct SurfaceInfo {
            pub id: u16,
            pub win_id: u16,
            pub owner_pid: u32,
            pub state: SurfaceState,
            pub flags: SurfaceFlags,
            pub input: Option<SurfaceInput>,
            pub primary: bool,
        }

        impl SurfaceInfo {
            pub fn is_primary(&self) -> bool {
                self.primary
            }
        }

        thread_local! {
            static SURFACES: RefCell<(Option<u16>, Vec<SurfaceInfo>)> =
                const { RefCell::new((None, Vec::new())) };
        }

        pub fn set_surfaces(focus: Option<u16>, surfaces: Vec<SurfaceInfo>) {
            SURFACES.with(|s| *s.borrow_mut() = (focus, surfaces));
        }

        pub fn focused_id() -> Option<u16> {
            SURFACES.with(|s| s.borrow().0)
        }

        pub fn surface_snapshot(id: u16) -> Option<SurfaceInfo> {
            SURFACES.with(|s| s.borrow().1.iter().find(|info| info.win_id == id).copied())
        }

        pub fn renderer_mode_is_gpu_full() -> bool {
            false
        }
    }
}

#[macro_export]
macro_rules! serial_println {
    ($($args:tt)*) => {{ let _ = format_args!($($args)*); }};
}

pub mod trace {
    pub mod klog2 {
        pub fn emit_focus_route_changed(_id: u16, _pid: u32) {}

        pub fn emit_input_event_routed(_id: u16, _pid: u32, _kind: u16, _flags: u16) {}
    }
}

#[path = "support/input_route_cpu_tests.rs"]
mod input_route_cpu_tests;

#[path = "../src/ui/renderer.rs"]
mod renderer;

use drivers::framebuffer::ClipRect;
use renderer::{Renderer, SoftwareRenderer};

const DAMAGE: [ClipRect; 2] = [
    ClipRect {
        x: 1,
        y: 1,
        w: 1,
        h: 2,
    },
    ClipRect {
        x: 3,
        y: 3,
        w: 1,
        h: 1,
    },
];

fn reset(output_active: bool) {
    with_fb(|fb| {
        *fb = Framebuffer {
            output_active,
            ..Framebuffer::default()
        };
    });
}

#[test]
fn software_damage_preserves_pixels_outside_two_disjoint_updates() {
    reset(false);
    assert!(SoftwareRenderer.present_damage(&DAMAGE));
    with_fb(|fb| {
        let mut expected = [0; 16];
        for i in [5, 9, 15] {
            expected[i] = fb.shadow[i];
        }
        assert_eq!(fb.scanout, expected);
        assert_eq!(fb.events, [Event::CopyDamage(DAMAGE.to_vec())]);
    });
}

#[test]
fn two_dimensional_output_keeps_partial_damage_and_copy_flush_present_order() {
    reset(true);
    assert!(SoftwareRenderer.present_damage(&DAMAGE));
    with_fb(|fb| {
        assert_eq!(fb.scanout[0], 0);
        assert_eq!(fb.scanout[5], fb.shadow[5]);
        assert_eq!(
            fb.events,
            [
                Event::CopyDamage(DAMAGE.to_vec()),
                Event::FlushDamage(DAMAGE.to_vec()),
                Event::Present(DAMAGE.to_vec()),
            ]
        );
    });
}

#[test]
fn failed_damage_copy_never_flushes_or_presents_stale_pixels() {
    reset(true);
    with_fb(|fb| fb.copy_ok = false);
    assert!(!SoftwareRenderer.present_damage(&DAMAGE));
    with_fb(|fb| {
        assert_eq!(fb.scanout, [0; 16]);
        assert_eq!(fb.events, [Event::CopyDamage(DAMAGE.to_vec())]);
    });
}

#[test]
fn failed_full_copy_never_flushes_or_presents_stale_pixels() {
    reset(true);
    with_fb(|fb| fb.copy_ok = false);
    assert!(!SoftwareRenderer.present());
    with_fb(|fb| {
        assert_eq!(fb.scanout, [0; 16]);
        assert_eq!(fb.events, [Event::CopyFull]);
    });
}

#[test]
fn empty_damage_has_no_effect_even_with_an_active_output() {
    reset(true);
    assert!(SoftwareRenderer.present_damage(&[]));
    with_fb(|fb| assert!(fb.events.is_empty()));
}

#[test]
fn output_failure_is_returned_to_the_compositor() {
    reset(true);
    with_fb(|fb| fb.output_ok = false);
    assert!(!SoftwareRenderer.present_damage(&DAMAGE));
}

#[test]
fn direct_framebuffer_writes_still_flush_before_transfer() {
    reset(true);
    with_fb(|fb| fb.shadow_enabled = false);
    assert!(SoftwareRenderer.present_damage(&DAMAGE));
    with_fb(|fb| {
        assert_eq!(
            fb.events,
            [
                Event::FlushDamage(DAMAGE.to_vec()),
                Event::Present(DAMAGE.to_vec()),
            ]
        )
    });
}

#[test]
fn full_present_copies_all_pixels_and_uses_the_full_output_extent() {
    reset(true);
    assert!(SoftwareRenderer.present());
    with_fb(|fb| {
        assert_eq!(fb.scanout, fb.shadow);
        assert_eq!(
            fb.events,
            [
                Event::CopyFull,
                Event::FlushFull,
                Event::Present(vec![ClipRect {
                    x: 0,
                    y: 0,
                    w: 4,
                    h: 4
                },])
            ]
        );
    });
}

#[test]
fn repeated_updates_do_not_publish_unsubmitted_shadow_pixels() {
    reset(true);
    let mut renderer = SoftwareRenderer;
    for frame in 1..=12u8 {
        with_fb(|fb| {
            fb.events.clear();
            // Pending content belongs to another update and is outside damage.
            fb.shadow[0] = frame as u32;
        });
        renderer.fill_rect_rgb(1, 1, 1, 2, [frame, 0, 0]);
        renderer.fill_rect_rgb(3, 3, 1, 1, [0, frame, 0]);
        assert!(renderer.present_damage(&DAMAGE));
        with_fb(|fb| {
            assert_eq!(
                fb.scanout[0], 0,
                "unsubmitted pixels escaped on frame {frame}"
            );
            assert_eq!(fb.scanout[5], u32::from(frame) << 16);
            assert_eq!(fb.scanout[9], u32::from(frame) << 16);
            assert_eq!(fb.scanout[15], u32::from(frame) << 8);
            assert_eq!(
                fb.events,
                [
                    Event::CopyDamage(DAMAGE.to_vec()),
                    Event::FlushDamage(DAMAGE.to_vec()),
                    Event::Present(DAMAGE.to_vec()),
                ]
            );
        });
    }
}
