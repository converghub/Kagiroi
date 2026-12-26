//! The parts the shell is assembled from: cards, tags, pills, buttons,
//! chips and icons. Every part is drawn in the look of its surface
//! (`surface.th`), so a part looks the same wherever it is used and a change
//! of look reaches all of them.
//!
//! A part draws; it does not decide. Where a part sits and what it means is
//! the caller's (`panels.rs`), and what the pointer may touch is
//! `pointer.rs`'s.

use super::layout::{CARD_HEAD_H, ShellRect};
use super::paint::{self, Rgb, Surface};
use super::theme::ShellThemeV1;

/// How the pointer touches a part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Touch {
    Rest,
    Hover,
    Pressed,
}

impl Touch {
    /// Strength of the wash laid over a touched part, in the look's line
    /// color.
    pub(super) const fn wash(self) -> u8 {
        match self {
            Self::Rest => 0,
            Self::Hover => 18,
            Self::Pressed => 36,
        }
    }
}

/// A card: its translucent body, its outline and the bright line along its
/// upper edge. No grip: a card that can be picked up gets one from the value
/// layer (`grip`), which knows where the pointer is, and its title stands
/// right of the grip's seat (`movable_title_x`); any other card's title
/// starts at the look's padding (`title_x`).
pub(super) fn card(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, th.radius(), th.card, th.card_alpha);
    card_frame(surface, r);
}

/// Where the title of a card that cannot be picked up starts.
pub(super) const fn title_x(th: &ShellThemeV1, card: ShellRect) -> i32 {
    card.x + th.card_pad()
}

/// Where the title of a card that can be picked up starts: right of the
/// grip's seat, whatever the look's padding.
pub(super) const fn movable_title_x(th: &ShellThemeV1, card: ShellRect) -> i32 {
    let pad = th.card_pad();
    card.x + if pad > GRIP_SEAT_W { pad } else { GRIP_SEAT_W }
}

/// The terminal's card: a panel's outline and lit upper edge around an
/// opaque body, because the terminal keeps its text on a ground of one
/// color (`ShellTerminalColorsV1::ground`, the card's own). No grip: it
/// stays where the work area is.
pub(super) fn solid_card(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    card_frame(surface, r);
}

/// A card's outline and the bright line along its upper edge.
fn card_frame(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha);
    // The upper edge catches the light, as a pane of glass would.
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + th.radius(),
            y: r.y + 1,
            w: r.w - th.radius() * 2,
            h: 1,
        },
        th.line,
        th.edge_alpha,
    );
}

/// The grip's seat: the left end of a card header, as wide as this. The
/// grip stands in its middle, across and down.
pub(super) const GRIP_SEAT_W: i32 = 24;
/// Side of a grip's dot, and the distance from one row of dots to the next.
pub(super) const GRIP_DOT: i32 = 2;
pub(super) const GRIP_PITCH: i32 = 4;
/// Space between the two columns of dots: at rest, while the pointer is
/// near (parted), and while the card is carried (closed).
pub(super) const GRIP_GAP_REST: i32 = 2;
pub(super) const GRIP_GAP_NEAR: i32 = 3;
pub(super) const GRIP_GAP_CARRY: i32 = 1;
/// A row of dots lights this much later than the row above it when the
/// card is let go.
pub(super) const GRIP_ROW_DELAY_MS: u64 = 50;
/// How long the dots of a card that was let go light, row by row.
pub(super) const GRIP_LAND_MS: u64 = super::motion::SHOW_MS + 2 * GRIP_ROW_DELAY_MS;

/// How a grip shows: the color and strength of each row of dots, top
/// first, and the space between its two columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GripLook {
    pub(super) rows: [(Rgb, u8); 3],
    pub(super) gap: i32,
}

impl GripLook {
    pub(super) const fn even(color: Rgb, alpha: u8, gap: i32) -> Self {
        Self {
            rows: [(color, alpha); 3],
            gap,
        }
    }
}

/// The six dots of a grip in the header of `card`, at whole pixels: two
/// columns `gap` apart, three rows `GRIP_PITCH` apart, in the middle of
/// the seat.
pub(super) fn grip_dots(card: ShellRect, gap: i32) -> [ShellRect; 6] {
    let w = GRIP_DOT * 2 + gap;
    let h = GRIP_PITCH * 2 + GRIP_DOT;
    let x0 = card.x + (GRIP_SEAT_W - w) / 2;
    let y0 = card.y + (CARD_HEAD_H - h) / 2;
    core::array::from_fn(|i| ShellRect {
        x: x0 + (i as i32 % 2) * (GRIP_DOT + gap),
        y: y0 + (i as i32 / 2) * GRIP_PITCH,
        w: GRIP_DOT,
        h: GRIP_DOT,
    })
}

/// The dots at the left of a card header that say it can be picked up.
pub(super) fn grip(surface: &mut Surface<'_>, card: ShellRect, look: GripLook) {
    for (i, dot) in grip_dots(card, look.gap).into_iter().enumerate() {
        let (color, alpha) = look.rows[i / 2];
        paint::blend_rect(surface, dot, color, alpha);
    }
}

/// Outlined tag at the right end of a card header.
pub(super) fn tag(surface: &mut Surface<'_>, card: ShellRect, label: &str, color: Rgb) {
    let cy = card.y + CARD_HEAD_H / 2;
    let th = surface.th;
    let text_style = th.text(11, color);
    let text_w = paint::measure(label, text_style).min(card.w / 2);
    let pill = ShellRect {
        x: card.right() - 10 - text_w - 16,
        y: cy - 10,
        w: text_w + 16,
        h: 20,
    };
    paint::stroke_round_rect(surface, pill, 10, color, 70);
    let _ = paint::text(
        surface,
        pill.x + 8,
        th.text_top(cy, 11),
        text_style,
        label,
        text_w + 1,
    );
}

/// A tinted pill with a dot and a label, ending at the right end of `r`.
pub(super) fn pill(surface: &mut Surface<'_>, r: ShellRect, label: &str, color: Rgb) {
    let th = surface.th;
    let text_style = th.text(12, color);
    let text_w = paint::measure(label, text_style).min(r.w - 30);
    let cy = r.y + r.h / 2;
    let pill = ShellRect {
        x: r.right() - text_w - 30,
        y: cy - 11,
        w: text_w + 30,
        h: 22,
    };
    paint::fill_round_rect(surface, pill, 11, color, 20);
    paint::stroke_round_rect(surface, pill, 11, color, 70);
    paint::fill_circle(surface, (pill.x + 12) as f32, cy as f32, 3.0, color, 255);
    let _ = paint::text(
        surface,
        pill.x + 21,
        th.text_top(cy, 12),
        text_style,
        label,
        text_w + 1,
    );
}

/// The ground of a square button in a bar. `active` is the color of the
/// state the button has switched on, when it has. Returns the color for its
/// icon and where the icon's center goes: a pressed button's icon sits one
/// pixel lower.
pub(super) fn tool_button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    touch: Touch,
    active: Option<Rgb>,
) -> (Rgb, i32, i32) {
    let th = surface.th;
    if let Some(color) = active {
        paint::fill_round_rect(surface, r, 8, color, 34 + touch.wash() / 2);
        paint::stroke_round_rect(surface, r, 8, color, 96);
    } else if touch != Touch::Rest {
        paint::fill_round_rect(surface, r, 8, th.line, touch.wash());
    }
    let ink = match (active, touch) {
        (Some(color), _) => color,
        (None, Touch::Rest) => th.ink_soft,
        (None, _) => th.ink,
    };
    (
        ink,
        r.x + r.w / 2,
        r.y + r.h / 2 + i32::from(touch == Touch::Pressed),
    )
}

/// The ground of a small round button on a card. Returns its icon's color.
pub(super) fn round_button(surface: &mut Surface<'_>, r: ShellRect, touch: Touch) -> Rgb {
    let th = surface.th;
    paint::fill_round_rect(surface, r, r.h / 2, th.line, 14 + touch.wash());
    if touch == Touch::Rest {
        th.ink_soft
    } else {
        th.ink
    }
}

/// The ground of a chip: an outlined pill that is a button. Returns the
/// color for what stands on it.
pub(super) fn chip(surface: &mut Surface<'_>, r: ShellRect, touch: Touch) -> Rgb {
    let th = surface.th;
    paint::fill_round_rect(surface, r, r.h / 2, th.line, 10 + touch.wash());
    paint::stroke_round_rect(surface, r, r.h / 2, th.line, 44);
    if touch == Touch::Rest {
        th.ink_soft
    } else {
        th.ink
    }
}

/// How wide the cap of a key called `label` is.
pub(super) fn key_cap_width(surface: &Surface<'_>, label: &str) -> i32 {
    key_cap_width_in(&surface.th, label)
}

/// How wide the cap of a key called `label` is in the look `th`, for a
/// caller that sizes a surface before it has one.
pub(super) fn key_cap_width_in(th: &ShellThemeV1, label: &str) -> i32 {
    paint::measure(label, th.text(11, [0; 3])) + 14
}

/// A key as it is printed on a keyboard: its name in a small outlined cap
/// that ends at `right`. Returns the cap's width.
pub(super) fn key_cap(surface: &mut Surface<'_>, right: i32, cy: i32, label: &str) -> i32 {
    let th = surface.th;
    let w = key_cap_width(surface, label);
    let cap = ShellRect {
        x: right - w,
        y: cy - 9,
        w,
        h: 18,
    };
    paint::fill_round_rect(surface, cap, 4, th.line, 14);
    paint::stroke_round_rect(surface, cap, 4, th.line, 44);
    let _ = paint::text(
        surface,
        cap.x + 7,
        th.text_top(cy, 11),
        th.text(11, th.ink_soft),
        label,
        w - 8,
    );
    w
}

/// A sheet that lies over everything else: a soft shadow, an opaque body
/// and an outline.
pub(super) fn sheet(surface: &mut Surface<'_>, r: ShellRect) {
    let th = surface.th;
    for (grow, alpha) in [(10, 14), (6, 22), (3, 30)] {
        paint::fill_round_rect(
            surface,
            ShellRect {
                x: r.x - grow,
                y: r.y - grow + 6,
                w: r.w + grow * 2,
                h: r.h + grow * 2,
            },
            th.radius() + grow,
            [0, 0, 0],
            alpha,
        );
    }
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha.max(40));
}

/// One entry of a list. `chosen` is the color of the entry the keyboard
/// stands on, when this is it; `hint` is shown at its right end.
pub(super) fn list_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    hint: Option<&str>,
    chosen: Option<Rgb>,
    touch: Touch,
) {
    if let Some(color) = chosen {
        chosen_row(surface, r, color, touch);
    }
    list_row_words(surface, r, title, hint, chosen.is_some(), touch);
}

/// An entry of a list without the wash of a chosen one: its words in
/// strong ink when it is `lit` (chosen), the wash a touch gives an entry
/// that is not. For a list that draws the chosen wash itself, sliding
/// (`chosen_row`, `chosen_slide`).
pub(super) fn list_row_words(
    surface: &mut Surface<'_>,
    r: ShellRect,
    title: &str,
    hint: Option<&str>,
    lit: bool,
    touch: Touch,
) {
    let th = surface.th;
    if !lit && touch != Touch::Rest {
        paint::fill_round_rect(surface, r, 7, th.line, touch.wash());
    }
    let cy = r.y + r.h / 2;
    let hint_w = match hint {
        Some(hint) => {
            paint::text_right(
                surface,
                r.right() - 12,
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                hint,
                80,
            ) + 12
        }
        None => 0,
    };
    let ink = if lit || touch != Touch::Rest {
        th.ink
    } else {
        th.ink_soft
    };
    let _ = paint::text(
        surface,
        r.x + 12,
        th.text_top(cy, 13),
        th.text(13, ink),
        title,
        r.w - 24 - hint_w,
    );
}

/// A small sign. Signs that stand for a state take that state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Icon {
    /// The light: a sun in the given color, or an empty ring without one.
    Light(Option<Rgb>),
    /// The panel column: on the left (`Some(true)`), on the right, or
    /// hidden (`None`).
    Side(Option<bool>),
    /// Four tiles: arranging the panels.
    Tiles,
    /// A moving dot with its trail, or a dot at rest.
    Motion(bool),
    /// Two overlapping swatches: the look.
    Look,
    Minus,
    Plus,
    /// A magnifying glass: finding a command.
    Search,
    /// A prompt in a frame: the terminal.
    Terminal,
    /// Two overlapping frames: the open windows.
    Windows,
    /// A trace: the system's measurements.
    Pulse,
    /// A stack of bars: the processes.
    Processes,
    /// A speech bubble: the messages.
    Messages,
    /// A sheet with lines: a note.
    Note,
    /// A frame with an arrow out of it: a program to start.
    Launch,
    /// A wheel with teeth: the settings.
    Gear,
    /// A wire cube with the top face lifted.
    City,
    /// An arrow into an open box: what arrives.
    Parcel,
    /// A chip with its pins: the Kernel.
    Core,
    /// A small house: the person's own files.
    Home,
    /// A small folder: the working folder.
    Folder,
    /// A small clock: the temporary files.
    Clock,
}

/// Draws `icon` centered on (`cx`, `cy`) in `ink`.
pub(super) fn icon(surface: &mut Surface<'_>, icon: Icon, cx: i32, cy: i32, ink: Rgb) {
    let (fx, fy) = (cx as f32, cy as f32);
    let bar = |surface: &mut Surface<'_>, x: i32, y: i32, w: i32, h: i32| {
        paint::fill_rect(surface, ShellRect { x, y, w, h }, ink);
    };
    match icon {
        Icon::City => {
            let p = |x: f32, y: f32| (fx + x, fy + y);
            let left = p(-8., -4.);
            let right = p(8., -4.);
            let middle = p(0., 0.);
            let bottom = p(0., 9.);
            for (a, b) in [
                (left, p(0., -8.)),
                (p(0., -8.), right),
                (left, middle),
                (middle, right),
                (left, p(-8., 5.)),
                (right, p(8., 5.)),
                (p(-8., 5.), bottom),
                (p(8., 5.), bottom),
                (middle, bottom),
            ] {
                paint::line(surface, a, b, 1.35, ink, 248);
            }
        }
        Icon::Home => {
            for (a, b) in [
                ((-5.5, 0.), (0., -5.)),
                ((0., -5.), (5.5, 0.)),
                ((-3.8, -1.), (-3.8, 4.5)),
                ((3.8, -1.), (3.8, 4.5)),
                ((-3.8, 4.5), (3.8, 4.5)),
            ] {
                paint::line(
                    surface,
                    (fx + a.0, fy + a.1),
                    (fx + b.0, fy + b.1),
                    1.3,
                    ink,
                    245,
                );
            }
        }
        Icon::Folder => {
            for (a, b) in [
                ((-5., -4.), (-1.5, -4.)),
                ((-1.5, -4.), (0., -2.4)),
                ((0., -2.4), (5., -2.4)),
                ((5., -2.4), (5., 4.)),
                ((5., 4.), (-5., 4.)),
                ((-5., 4.), (-5., -4.)),
            ] {
                paint::line(
                    surface,
                    (fx + a.0, fy + a.1),
                    (fx + b.0, fy + b.1),
                    1.3,
                    ink,
                    245,
                );
            }
        }
        Icon::Clock => {
            paint::ring(surface, fx, fy, 5., 1.3, ink, 245);
            paint::line(surface, (fx, fy), (fx, fy - 3.), 1.2, ink, 245);
            paint::line(surface, (fx, fy), (fx + 2.4, fy + 1.), 1.2, ink, 245);
        }
        Icon::Parcel => {
            for (a, b) in [
                ((0., -8.), (0., 2.)),
                ((-3.8, -1.8), (0., 2.)),
                ((3.8, -1.8), (0., 2.)),
                ((-7.5, 1.), (-7.5, 7.)),
                ((-7.5, 7.), (7.5, 7.)),
                ((7.5, 7.), (7.5, 1.)),
            ] {
                paint::line(
                    surface,
                    (fx + a.0, fy + a.1),
                    (fx + b.0, fy + b.1),
                    1.6,
                    ink,
                    250,
                );
            }
        }
        Icon::Core => {
            let frame = ShellRect {
                x: cx - 5,
                y: cy - 5,
                w: 11,
                h: 11,
            };
            paint::stroke_round_rect(surface, frame, 2, ink, 255);
            bar(surface, cx - 1, cy - 1, 3, 3);
            for at in [-3, 0, 3] {
                for (x, y, w, h) in [
                    (cx + at, cy - 8, 1, 3),
                    (cx + at, cy + 6, 1, 3),
                    (cx - 8, cy + at, 3, 1),
                    (cx + 6, cy + at, 3, 1),
                ] {
                    bar(surface, x, y, w, h);
                }
            }
        }
        Icon::Light(None) => paint::ring(surface, fx, fy, 4.0, 1.4, ink, 255),
        Icon::Light(Some(color)) => {
            paint::fill_circle(surface, fx, fy, 3.4, color, 255);
            for (dx, dy) in [
                (7.6, 0.0),
                (5.4, 5.4),
                (0.0, 7.6),
                (-5.4, 5.4),
                (-7.6, 0.0),
                (-5.4, -5.4),
                (0.0, -7.6),
                (5.4, -5.4),
            ] {
                paint::fill_circle(surface, fx + dx, fy + dy, 0.9, ink, 255);
            }
        }
        Icon::Side(side) => {
            let frame = ShellRect {
                x: cx - 8,
                y: cy - 6,
                w: 16,
                h: 12,
            };
            paint::stroke_round_rect(surface, frame, 3, ink, 255);
            if let Some(left) = side {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: if left { cx - 6 } else { cx + 2 },
                        y: cy - 4,
                        w: 4,
                        h: 8,
                    },
                    1,
                    ink,
                    255,
                );
            }
        }
        Icon::Tiles => {
            for (dx, dy) in [(-6, -6), (1, -6), (-6, 1), (1, 1)] {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: cx + dx,
                        y: cy + dy,
                        w: 5,
                        h: 5,
                    },
                    1,
                    ink,
                    255,
                );
            }
        }
        Icon::Motion(true) => {
            paint::fill_circle(surface, fx + 4.5, fy, 3.0, ink, 255);
            for (dx, radius, alpha) in [(-1.5, 1.5, 200), (-5.0, 1.2, 140), (-8.0, 0.9, 90)] {
                paint::fill_circle(surface, fx + dx, fy, radius, ink, alpha);
            }
        }
        Icon::Motion(false) => paint::fill_circle(surface, fx, fy, 3.0, ink, 255),
        Icon::Look => {
            let back = ShellRect {
                x: cx - 7,
                y: cy - 7,
                w: 10,
                h: 10,
            };
            paint::stroke_round_rect(surface, back, 3, ink, 255);
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: cx - 2,
                    y: cy - 2,
                    w: 9,
                    h: 9,
                },
                3,
                ink,
                255,
            );
        }
        Icon::Search => {
            paint::ring(surface, fx - 1.5, fy - 1.5, 4.5, 1.5, ink, 255);
            for step in [2.6, 3.8, 5.0] {
                paint::fill_circle(surface, fx + step, fy + step, 0.95, ink, 255);
            }
        }
        Icon::Terminal => {
            let frame = ShellRect {
                x: cx - 9,
                y: cy - 7,
                w: 18,
                h: 14,
            };
            paint::stroke_round_rect(surface, frame, 3, ink, 255);
            paint::line(surface, (fx - 5.0, fy - 2.5), (fx - 2.0, fy), 1.4, ink, 255);
            paint::line(surface, (fx - 2.0, fy), (fx - 5.0, fy + 2.5), 1.4, ink, 255);
            paint::line(
                surface,
                (fx + 0.5, fy + 3.0),
                (fx + 4.5, fy + 3.0),
                1.4,
                ink,
                255,
            );
        }
        Icon::Windows => {
            for (dx, dy) in [(-9, -7), (-3, -2)] {
                let frame = ShellRect {
                    x: cx + dx,
                    y: cy + dy,
                    w: 12,
                    h: 9,
                };
                paint::stroke_round_rect(surface, frame, 2, ink, 255);
            }
        }
        Icon::Pulse => {
            let points = [
                (-9.0, 3.0),
                (-4.5, -3.0),
                (-0.5, 2.0),
                (3.5, -6.0),
                (8.5, 1.0),
            ];
            for pair in points.windows(2) {
                paint::line(
                    surface,
                    (fx + pair[0].0, fy + pair[0].1),
                    (fx + pair[1].0, fy + pair[1].1),
                    1.5,
                    ink,
                    255,
                );
            }
        }
        Icon::Processes => {
            for (dy, w) in [(-6, 16), (-1, 11), (4, 14)] {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: cx - 8,
                        y: cy + dy,
                        w,
                        h: 3,
                    },
                    1,
                    ink,
                    255,
                );
            }
        }
        Icon::Messages => {
            let bubble = ShellRect {
                x: cx - 8,
                y: cy - 7,
                w: 16,
                h: 11,
            };
            paint::stroke_round_rect(surface, bubble, 3, ink, 255);
            paint::line(
                surface,
                (fx - 4.5, fy + 3.5),
                (fx - 4.5, fy + 7.0),
                1.4,
                ink,
                255,
            );
            paint::line(
                surface,
                (fx - 4.5, fy + 7.0),
                (fx - 0.5, fy + 3.5),
                1.4,
                ink,
                255,
            );
            for dx in [-3.5f32, 0.0, 3.5] {
                paint::fill_circle(surface, fx + dx, fy - 1.5, 1.0, ink, 255);
            }
        }
        Icon::Note => {
            let sheet = ShellRect {
                x: cx - 6,
                y: cy - 7,
                w: 12,
                h: 14,
            };
            paint::stroke_round_rect(surface, sheet, 2, ink, 255);
            for (dy, w) in [(-3, 6), (0, 6), (3, 4)] {
                bar(surface, cx - 3, cy + dy, w, 1);
            }
        }
        Icon::Launch => {
            let frame = ShellRect {
                x: cx - 7,
                y: cy - 5,
                w: 12,
                h: 12,
            };
            paint::stroke_round_rect(surface, frame, 3, ink, 255);
            for (from, to) in [
                ((-1.0, 1.0), (6.5, -6.5)),
                ((2.0, -6.5), (6.5, -6.5)),
                ((6.5, -6.5), (6.5, -2.0)),
            ] {
                paint::line(
                    surface,
                    (fx + from.0, fy + from.1),
                    (fx + to.0, fy + to.1),
                    1.4,
                    ink,
                    255,
                );
            }
        }
        Icon::Gear => {
            // Eight teeth around a ring, and the hole in the middle.
            for tooth in 0..8 {
                let angle = tooth as f32 * core::f32::consts::FRAC_PI_4;
                let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
                paint::line(
                    surface,
                    (fx + cos * 5.0, fy + sin * 5.0),
                    (fx + cos * 8.0, fy + sin * 8.0),
                    2.2,
                    ink,
                    255,
                );
            }
            paint::ring(surface, fx, fy, 5.0, 2.2, ink, 255);
            paint::ring(surface, fx, fy, 1.8, 1.4, ink, 255);
        }
        Icon::Minus => bar(surface, cx - 4, cy - 1, 8, 2),
        Icon::Plus => {
            bar(surface, cx - 4, cy - 1, 8, 2);
            bar(surface, cx - 1, cy - 4, 2, 8);
        }
    }
}

// ---- buttons, tabs and the chosen row ---------------------------------------------

/// What a button does on its face: a face has at most one `Primary`, the
/// one thing it is there for; `Normal` is an ordinary action and `Quiet`
/// one beside the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonLevel {
    /// Filled: the look's strongest ink as its ground, the ground's color as
    /// its words.
    Primary,
    /// An outline around its words.
    Normal,
    /// Its words alone; the outline shows while the pointer is on it.
    Quiet,
}

/// Corner radius of a button.
pub(super) const BUTTON_RADIUS: i32 = 7;
/// Size of a button's words.
pub(super) const BUTTON_TEXT_PX: u16 = 12;
/// Room between a button's words and its sides.
pub(super) const BUTTON_PAD: i32 = 12;

/// How wide a button that says `label` is in the look `th`.
pub(super) fn button_width(th: &ShellThemeV1, label: &str) -> i32 {
    paint::measure(label, th.text(BUTTON_TEXT_PX, [0; 3])) + BUTTON_PAD * 2
}

/// How far the pointer's touch of a part has come `since_ms` after it
/// changed: from 0.0 to 1.0 over `motion::TOUCH_MS`, eased out. Without
/// motion it is there at once.
pub(super) fn touch_amount(touch: Touch, since_ms: Option<u64>, moves: bool) -> f32 {
    let target = if touch == Touch::Rest { 0.0 } else { 1.0 };
    match since_ms {
        Some(since) if moves => {
            let t =
                super::motion::ease_out(super::motion::progress(since, super::motion::TOUCH_MS));
            if target > 0.0 { t } else { 1.0 - t }
        }
        _ => target,
    }
}

/// A button saying `label` in `r`, at `level`. `lit` is how far the
/// pointer's touch has come (`touch_amount`); `pressed` while the button is
/// held down.
pub(super) fn button(
    surface: &mut Surface<'_>,
    r: ShellRect,
    label: &str,
    level: ButtonLevel,
    lit: f32,
    pressed: bool,
) {
    let th = surface.th;
    let lit = lit.clamp(0.0, 1.0);
    let ink = match level {
        ButtonLevel::Primary => {
            let ground = paint::mix(
                th.ink,
                th.ink_soft,
                0.14 * lit + if pressed { 0.14 } else { 0.0 },
            );
            paint::fill_round_rect(surface, r, BUTTON_RADIUS, ground, 255);
            th.card
        }
        ButtonLevel::Normal | ButtonLevel::Quiet => {
            let rest = if level == ButtonLevel::Normal {
                f32::from(th.line_alpha.max(40))
            } else {
                0.0
            };
            if pressed {
                paint::fill_round_rect(surface, r, BUTTON_RADIUS, th.line, Touch::Pressed.wash());
            }
            // The outline goes from the line's color to the faint ink as
            // the pointer comes.
            let line = (rest * (1.0 - lit)) as u8;
            if line > 0 {
                paint::stroke_round_rect(surface, r, BUTTON_RADIUS, th.line, line);
            }
            let faint = (255.0 * lit) as u8;
            if faint > 0 {
                paint::stroke_round_rect(surface, r, BUTTON_RADIUS, th.ink_faint, faint);
            }
            paint::mix(th.ink_soft, th.ink, lit)
        }
    };
    let style = th.text(BUTTON_TEXT_PX, ink);
    let w = paint::measure(label, style).min(r.w - 4);
    let _ = paint::text(
        surface,
        r.x + (r.w - w) / 2,
        th.text_top(r.y + r.h / 2 + i32::from(pressed), BUTTON_TEXT_PX),
        style,
        label,
        w + 1,
    );
}

/// Size of a tab's words, and the room between two tabs.
pub(super) const TAB_TEXT_PX: u16 = super::theme::SHELL_TEXT_BODY;
pub(super) const TAB_GAP: i32 = 18;
/// Height of the line under the chosen tab.
pub(super) const TAB_LINE_H: i32 = 2;

/// Where each of `labels` stands as a tab in a strip that starts at `x`,
/// with the strip moved `scroll` to the left: (left, width) of each.
pub(super) fn tab_spans<'a>(
    th: &'a ShellThemeV1,
    labels: &'a [&'a str],
    x: i32,
    scroll: i32,
) -> impl Iterator<Item = (i32, i32)> + 'a {
    let mut at = x - scroll;
    labels.iter().map(move |label| {
        let w = paint::measure(label, th.text(TAB_TEXT_PX, [0; 3]));
        let span = (at, w);
        at += w + TAB_GAP;
        span
    })
}

/// How far a strip of `labels` in `w` is moved to the left so that tab
/// `chosen` shows whole: 0 while they all fit; the strip stays one row.
pub(super) fn tab_scroll(th: &ShellThemeV1, labels: &[&str], w: i32, chosen: usize) -> i32 {
    let spans: alloc::vec::Vec<(i32, i32)> = tab_spans(th, labels, 0, 0).collect();
    let total = spans.last().map_or(0, |(x, w)| x + w);
    if total <= w {
        return 0;
    }
    let Some(&(x, cw)) = spans.get(chosen) else {
        return 0;
    };
    (x + cw / 2 - w / 2).clamp(0, total - w)
}

/// A strip of tabs with a line under it, in `r`: the chosen tab in ink,
/// the others fainter, and a line of the accent under the chosen one.
/// `from` is the tab the line slides from and how far along it is (0.0 to
/// 1.0, eased by the caller over `motion::MOVE_MS`): it moves and takes the
/// new tab's width. Returns the tabs' spans as `tab_spans` gives them.
pub(super) fn tabs(
    surface: &mut Surface<'_>,
    r: ShellRect,
    labels: &[&str],
    chosen: usize,
    from: Option<(usize, f32)>,
    accent: Rgb,
) -> alloc::vec::Vec<(i32, i32)> {
    let th = surface.th;
    let scroll = tab_scroll(&th, labels, r.w, chosen);
    let spans: alloc::vec::Vec<(i32, i32)> = tab_spans(&th, labels, r.x, scroll).collect();
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x,
            y: r.bottom() - 1,
            w: r.w,
            h: 1,
        },
        th.line,
        th.line_alpha.max(30),
    );
    let cy = r.y + (r.h - TAB_LINE_H) / 2;
    for (at, (label, &(x, w))) in labels.iter().zip(spans.iter()).enumerate() {
        // A strip moved along shows only the tabs inside it.
        if x < r.x || x + w > r.right() {
            continue;
        }
        let ink = if at == chosen { th.ink } else { th.ink_faint };
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, TAB_TEXT_PX),
            th.text(TAB_TEXT_PX, ink),
            label,
            w + 1,
        );
    }
    if let Some(&(to_x, to_w)) = spans.get(chosen) {
        let (x, w) = match from.and_then(|(at, t)| spans.get(at).map(|s| (*s, t))) {
            Some(((fx, fw), t)) if t < 1.0 => {
                let t = t.clamp(0.0, 1.0);
                let lerp = |a: i32, b: i32| a + libm::roundf((b - a) as f32 * t) as i32;
                (lerp(fx, to_x), lerp(fw, to_w))
            }
            _ => (to_x, to_w),
        };
        let line = ShellRect {
            x: x.max(r.x),
            y: r.bottom() - TAB_LINE_H,
            w: (x + w).min(r.right()) - x.max(r.x),
            h: TAB_LINE_H,
        };
        if line.w > 0 {
            paint::fill_rect(surface, line, accent);
        }
    }
    spans
}

/// Strength of the accent a chosen row is washed in (`--dawn-low`, the
/// same share the terminal's lists use), and the width of the band of the
/// accent at its left end.
pub(super) const CHOSEN_WASH: u8 = 40;
pub(super) const CHOSEN_BAND_W: i32 = 2;

/// The row the keyboard stands on, in every list of the shell: the palette,
/// the settings, the list of keys, the sheets and the menu. A light wash of
/// `accent` and a band of it along the left end, as the terminal marks a
/// chosen block or candidate. `r` is where the wash stands now: between
/// two rows while it slides (`chosen_slide`).
pub(super) fn chosen_row(surface: &mut Surface<'_>, r: ShellRect, accent: Rgb, touch: Touch) {
    paint::fill_round_rect(surface, r, 6, accent, CHOSEN_WASH + touch.wash() / 3);
    paint::fill_rect(
        surface,
        ShellRect {
            x: r.x,
            y: r.y + 4,
            w: CHOSEN_BAND_W,
            h: (r.h - 8).max(2),
        },
        accent,
    );
}

/// Where a chosen row's wash stands `since_ms` after the choice moved from
/// `from` to `to`: it slides over `motion::TOUCH_MS`, eased out, and is at
/// `to` from then on, and at once without motion.
pub(super) fn chosen_slide(
    from: ShellRect,
    to: ShellRect,
    since_ms: u64,
    moves: bool,
) -> ShellRect {
    if !moves || from == to {
        return to;
    }
    let t = super::motion::ease_out(super::motion::progress(since_ms, super::motion::TOUCH_MS));
    if t >= 1.0 {
        return to;
    }
    let lerp = |a: i32, b: i32| a + libm::roundf((b - a) as f32 * t) as i32;
    ShellRect {
        x: lerp(from.x, to.x),
        y: lerp(from.y, to.y),
        w: lerp(from.w, to.w),
        h: lerp(from.h, to.h),
    }
}

/// Side of a dot of a seat's outline, and the distance from one dot to the
/// next; the dots stand on the surface's 4px grid.
pub(super) const SEAT_DOT: i32 = 2;
pub(super) const SEAT_PITCH: i32 = 4;

/// The dots of the outline of a seat in `r`: a row along its upper and
/// lower edges and a column along its sides, inside it by a pitch, so that
/// they keep off its rounded corners. Each is a square of `SEAT_DOT` at a
/// multiple of `SEAT_PITCH`.
pub(super) fn seat_dots(r: ShellRect) -> alloc::vec::Vec<ShellRect> {
    let up = |v: i32| {
        v.div_euclid(SEAT_PITCH) * SEAT_PITCH
            + if v.rem_euclid(SEAT_PITCH) == 0 {
                0
            } else {
                SEAT_PITCH
            }
    };
    let (x0, y0) = (up(r.x + SEAT_PITCH), up(r.y + SEAT_PITCH));
    let (x1, y1) = (
        r.right() - SEAT_PITCH - SEAT_DOT,
        r.bottom() - SEAT_PITCH - SEAT_DOT,
    );
    let mut dots = alloc::vec::Vec::new();
    if x1 < x0 || y1 < y0 {
        return dots;
    }
    let (xl, yl) = (
        x0 + (x1 - x0) / SEAT_PITCH * SEAT_PITCH,
        y0 + (y1 - y0) / SEAT_PITCH * SEAT_PITCH,
    );
    let dot = |x, y| ShellRect {
        x,
        y,
        w: SEAT_DOT,
        h: SEAT_DOT,
    };
    for x in (x0..=xl).step_by(SEAT_PITCH as usize) {
        dots.push(dot(x, y0));
        if yl > y0 {
            dots.push(dot(x, yl));
        }
    }
    for y in (y0 + SEAT_PITCH..yl).step_by(SEAT_PITCH as usize) {
        dots.push(dot(x0, y));
        if xl > x0 {
            dots.push(dot(xl, y));
        }
    }
    dots
}

/// Where something carried would land: the outline of its seat in `r`,
/// drawn in dots of `color`.
pub(super) fn seat(surface: &mut Surface<'_>, r: ShellRect, color: Rgb) {
    for dot in seat_dots(r) {
        paint::fill_rect(surface, dot, color);
    }
}
