//! toggle-group（切り替えの組）: a few buttons standing side by side, each
//! with a sign and a word, of which one is in effect: where the side column
//! stands. The one chosen takes the accent: its ground grows out from its
//! middle a little past its place and back, while the one it replaces lets
//! its accent go. Unlike `segmented-control`, each is a button of its own
//! and nothing slides between them.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Icon, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// One button of a group as it shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Toggle {
    /// How far it is chosen, 0.0 to 1.0; a little past 1.0 as its ground
    /// grows past its place.
    pub on: f32,
    pub lit: f32,
    pub pressed: bool,
    pub dim: bool,
}

/// How high a button of a group is.
pub(in super::super) fn height(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// A button of a group in `r`: its outline, the accent's ground while it
/// is chosen, and its sign and word.
pub(in super::super) fn draw_toggle(
    surface: &mut Surface<'_>,
    r: ShellRect,
    t: Toggle,
    icon: Icon,
    word: &str,
    accent: Rgb,
) {
    let th = surface.th;
    let radius = widgets::BUTTON_RADIUS;
    let on = t.on.max(0.0);
    paint::stroke_round_rect(
        surface,
        r,
        radius,
        th.line,
        (f32::from(th.line_alpha.max(40)) * (1.0 - on.min(1.0)) * if t.dim { 0.6 } else { 1.0 })
            as u8,
    );
    if !t.dim && t.lit > 0.0 && on < 1.0 {
        let wash = if t.pressed {
            Touch::Pressed.wash()
        } else {
            Touch::Hover.wash()
        };
        paint::fill_round_rect(surface, r, radius, th.line, (f32::from(wash) * t.lit) as u8);
    }
    let color = if t.dim { th.ink_dim } else { accent };
    if on > 0.0 {
        let scale = 0.7 + 0.3 * on;
        let w = libm::roundf(r.w as f32 * scale) as i32;
        let h = libm::roundf(r.h as f32 * scale) as i32;
        let ground = ShellRect {
            x: r.x + (r.w - w) / 2,
            y: r.y + (r.h - h) / 2,
            w,
            h,
        };
        let strength = on.min(1.0);
        paint::fill_round_rect(surface, ground, radius, color, (34.0 * strength) as u8);
        paint::stroke_round_rect(surface, ground, radius, color, (110.0 * strength) as u8);
    }
    let ink = if t.dim {
        th.ink_dim
    } else {
        paint::mix(paint::mix(th.ink_soft, th.ink, t.lit), accent, on.min(1.0))
    };
    let style = th.text(12, ink);
    let icon_w = 18;
    let gap = scaled(&th, 6);
    let w = icon_w + gap + paint::measure(word, style);
    let x = r.x + (r.w - w) / 2;
    let cy = r.y + r.h / 2 + i32::from(t.pressed);
    widgets::icon(surface, icon, x + icon_w / 2, cy, ink);
    let _ = kit::text_in(
        surface,
        r,
        x + icon_w + gap,
        th.text_top(cy, 12),
        style,
        word,
    );
}

/// How wide a button of a group that says `word` is.
pub(in super::super) fn width(th: &ShellThemeV1, word: &str) -> i32 {
    18 + scaled(th, 6) + paint::measure(word, th.text(12, [0; 3])) + scaled(th, 24)
}

/// How far a button chosen `since_ms` ago is chosen, its ground growing
/// past its place and back; and one let go, its accent going.
pub(in super::super) fn coming(since_ms: Option<u64>) -> f32 {
    since_ms.map_or(1.0, |t| ease_spring(progress(t, SHOW_MS)))
}

pub(in super::super) fn going(since_ms: Option<u64>) -> f32 {
    since_ms.map_or(0.0, |t| 1.0 - ease_out(progress(t, TOUCH_MS)))
}

// ---- the sample: where the side column stands ----------------------------------------

const PLACES: [(Icon, &str); 3] = [
    (Icon::Side(Some(true)), "左"),
    (Icon::Side(Some(false)), "右"),
    (Icon::Side(None), "隠す"),
];

/// Where the side column stands as the sample starts: on the right.
const AT_START: usize = 1;

fn buttons(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let h = height(th);
    let gap = scaled(th, 4);
    let mut x = r.x + scaled(th, 4);
    let y = r.y + (r.h - h) / 2;
    core::array::from_fn(|at| {
        let w = width(th, PLACES[at].1);
        let b = ShellRect { x, y, w, h };
        x += w + gap;
        b
    })
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let b = buttons(th, ShellRect::EMPTY);
    (b[2].right() + scaled(th, 4), height(th) + scaled(th, 8))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let state = look.state;
    for (at, b) in buttons(&th, r).iter().enumerate() {
        let mut t = Toggle {
            on: if at == AT_START { 1.0 } else { 0.0 },
            lit: 0.0,
            pressed: false,
            dim: state == ShellPartStateV1::Disabled,
        };
        match state {
            ShellPartStateV1::Hover if at == 0 => {
                t.lit = since.map_or(1.0, |s| ease_out(progress(s, TOUCH_MS)))
            }
            ShellPartStateV1::Pressed if at == 0 => {
                t.lit = 1.0;
                t.pressed = true;
            }
            ShellPartStateV1::Done if at == 0 => t.on = coming(since),
            ShellPartStateV1::Done if at == AT_START => t.on = going(since),
            _ => {}
        }
        draw_toggle(surface, *b, t, PLACES[at].0, PLACES[at].1, look.live);
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(SHOW_MS),
        _ => false,
    }
}

/// The place chosen in the sample's value.
fn chosen(value: u16) -> usize {
    (usize::from(value) + AT_START) % PLACES.len()
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (now, was) = (chosen(look.value), chosen(look.was));
    for (at, b) in buttons(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8);
        let on = if at == now {
            if was != now { coming(since) } else { 1.0 }
        } else if at == was {
            going(since)
        } else {
            0.0
        };
        draw_toggle(
            surface,
            *b,
            Toggle {
                on,
                lit: widgets::touch_amount(touch, None, false),
                pressed: touch == Touch::Pressed,
                dim: false,
            },
            PLACES[at].0,
            PLACES[at].1,
            look.live,
        );
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for b in buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let at = usize::from(control);
    (at < PLACES.len()).then(|| {
        let value = (at + PLACES.len() - AT_START) % PLACES.len();
        tried.valued(value as u16, now_ms)
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "toggle-group",
    group: ShellPartGroupV1::Base,
    name: "切り替えの組",
    role: "側列の置き場（左・右・隠す）のように、一つを選ぶボタンの組",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + TOUCH_MS * 2,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
