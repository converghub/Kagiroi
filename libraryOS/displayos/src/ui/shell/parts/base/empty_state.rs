//! empty-state（空のときの表示）: what is shown where a list has nothing:
//! what is not there, in one line, and what can be done next. When the
//! first thing comes, the words go up and away and its row rises into the
//! list. A list that could not be read says so instead, with the way to
//! try again.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, RISE_PX, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::motion::swap;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::spinner::{self, Spin};

/// What an empty list says: what is not there, what to do, and the button
/// that does it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Empty<'a> {
    pub what: &'a str,
    pub next: &'a str,
    pub button: Option<&'a str>,
}

/// The sign of an empty list: an open box, outlined.
fn box_sign(surface: &mut Surface<'_>, cx: i32, cy: i32, ink: Rgb, strength: f32) {
    let th = surface.th;
    let a = (255.0 * strength.clamp(0.0, 1.0)) as u8;
    let w = scaled(&th, 22) as f32;
    let h = scaled(&th, 14) as f32;
    let (cx, cy) = (cx as f32, cy as f32);
    let (l, r, top, bottom) = (
        cx - w / 2.0,
        cx + w / 2.0,
        cy - h / 2.0 + 3.0,
        cy + h / 2.0 + 3.0,
    );
    let t = 1.4;
    paint::line(surface, (l, top), (l, bottom), t, ink, a);
    paint::line(surface, (l, bottom), (r, bottom), t, ink, a);
    paint::line(surface, (r, bottom), (r, top), t, ink, a);
    // The flaps, open.
    paint::line(surface, (l, top), (l + w * 0.18, top - 5.0), t, ink, a);
    paint::line(surface, (r, top), (r - w * 0.18, top - 5.0), t, ink, a);
    paint::line(surface, (l + w * 0.32, top), (r - w * 0.32, top), t, ink, a);
}

/// An empty list in `r`, `strength` of the way there, moved `dy` down;
/// the button lit `lit` and held `pressed`. Returns where the button is.
pub(in super::super) fn draw_empty(
    surface: &mut Surface<'_>,
    r: ShellRect,
    empty: &Empty<'_>,
    strength: f32,
    dy: f32,
    lit: f32,
    pressed: bool,
    wrong: bool,
    ground: Rgb,
) -> Option<ShellRect> {
    let th = surface.th;
    if strength <= 0.0 {
        return None;
    }
    let dy = libm::roundf(dy) as i32;
    let x = r.x + scaled(&th, 52);
    let cy = r.y + scaled(&th, 22) + dy;
    box_sign(
        surface,
        r.x + scaled(&th, 24),
        cy,
        if wrong { th.attention } else { th.ink_faint },
        strength * 0.8,
    );
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(cy - scaled(&th, 8), 13),
        th.text(13, kit::faded(ground, th.ink, strength)),
        empty.what,
    );
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(cy + scaled(&th, 10), 11),
        th.text(11, kit::faded(ground, th.ink_faint, strength)),
        empty.next,
    );
    empty.button.map(|words| {
        let b = button_rect(&th, r, words, dy);
        if strength >= 1.0 {
            widgets::button(surface, b, words, ButtonLevel::Normal, lit, pressed);
        } else {
            let style = th.text(
                widgets::BUTTON_TEXT_PX,
                kit::faded(ground, th.ink_soft, strength),
            );
            paint::stroke_round_rect(
                surface,
                b,
                widgets::BUTTON_RADIUS,
                th.line,
                (f32::from(th.line_alpha.max(40)) * strength) as u8,
            );
            let w = paint::measure(words, style);
            let _ = paint::text(
                surface,
                b.x + (b.w - w) / 2,
                th.text_top(b.y + b.h / 2, widgets::BUTTON_TEXT_PX),
                style,
                words,
                w + 1,
            );
        }
        b
    })
}

fn button_rect(th: &ShellThemeV1, r: ShellRect, words: &str, dy: i32) -> ShellRect {
    let h = scaled(th, 26);
    ShellRect {
        x: r.x + scaled(th, 52),
        y: r.y + scaled(th, 48) + dy,
        w: widgets::button_width(th, words),
        h,
    }
}

// ---- the sample: the packages installed ------------------------------------------------

const EMPTY: Empty<'static> = Empty {
    what: "入っているパッケージはまだありません",
    next: "端末で pkg add <名前> と打つと入ります",
    button: Some("ripgrep を入れる"),
};
const UNREAD: Empty<'static> = Empty {
    what: "入っているものを読めませんでした",
    next: "置き場のディスクが見つかりません（pkgd）",
    button: Some("もう一度読む"),
};
const WORKING: &str = "ripgrep を入れています";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), scaled(th, 84))
}

/// The row of what came into the list, risen `t` of the way.
fn first_row(surface: &mut Surface<'_>, r: ShellRect, t: f32, ground: Rgb) {
    if t <= 0.0 {
        return;
    }
    let th = surface.th;
    let rise = RISE_PX * th.font_scale as f32 / 100.0 * (1.0 - t);
    let cy = r.y + scaled(&th, 16) + libm::roundf(rise) as i32;
    let x = r.x + scaled(&th, 8);
    let name = kit::digits(th.text(12, kit::faded(ground, th.ink, t)));
    let w = kit::text_in(surface, r, x, th.text_top(cy, 12), name, "ripgrep");
    let soft = th.text(11, kit::faded(ground, th.ink_soft, t));
    let _ = kit::text_in(
        surface,
        r,
        x + w + scaled(&th, 10),
        th.text_top(cy, 11),
        soft,
        "14.1.1・ELF・Linux 互換",
    );
    let size = th.text(11, kit::faded(ground, th.ink_faint, t));
    let sw = paint::measure("5.2 MiB", size);
    let _ = kit::text_in(
        surface,
        r,
        r.right() - scaled(&th, 8) - sw,
        th.text_top(cy, 11),
        size,
        "5.2 MiB",
    );
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(cy + scaled(&th, 22), 11),
        th.text(11, kit::faded(ground, th.ink_faint, t)),
        "世代 43 に入りました",
    );
}

/// The button while its work goes on: a ring turning before its words.
fn working(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let b = button_rect(&th, r, WORKING, 0);
    let b = ShellRect {
        w: b.w + scaled(&th, 22),
        ..b
    };
    paint::stroke_round_rect(surface, b, widgets::BUTTON_RADIUS, th.brand_low, 150);
    let size = scaled(&th, 12) as f32;
    spinner::draw_ring(
        surface,
        (b.x + scaled(&th, 16)) as f32,
        (b.y + b.h / 2) as f32,
        size,
        Spin::of(look),
    );
    let style = th.text(widgets::BUTTON_TEXT_PX, th.ink);
    let _ = kit::text_in(
        surface,
        b,
        b.x + scaled(&th, 28),
        th.text_top(b.y + b.h / 2, widgets::BUTTON_TEXT_PX),
        style,
        WORKING,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    match state {
        ShellPartStateV1::Running => {
            let _ = draw_empty(
                surface,
                r,
                &Empty {
                    button: None,
                    ..EMPTY
                },
                1.0,
                0.0,
                0.0,
                false,
                false,
                look.ground,
            );
            working(surface, r, look);
        }
        // The first came: the words go up, its row comes up into the list.
        ShellPartStateV1::Done => {
            let t = kit::eased(since, 0, MOVE_MS);
            let place = swap::swap(t, SWAP_PX * th.font_scale as f32 / 100.0);
            if t < 1.0 {
                let _ = draw_empty(
                    surface,
                    r,
                    &EMPTY,
                    place.old_strength,
                    place.old_dy,
                    0.0,
                    false,
                    false,
                    look.ground,
                );
            }
            first_row(
                surface,
                r,
                kit::eased(since, MOVE_MS / 2, SHOW_MS),
                look.ground,
            );
        }
        ShellPartStateV1::Failed => {
            let t = kit::eased(since, 0, SHOW_MS);
            let _ = draw_empty(surface, r, &UNREAD, t, 0.0, 0.0, false, true, look.ground);
            let size = scaled(&th, 10);
            kit::mark(
                surface,
                (r.x + scaled(&th, 30)) as f32,
                (r.y + scaled(&th, 24)) as f32,
                size as f32,
                kit::Mark::Cross,
                kit::landed(since),
                th.attention,
            );
        }
        _ => {
            let (lit, pressed) = match state {
                ShellPartStateV1::Hover => (kit::eased(since, 0, TOUCH_MS), false),
                ShellPartStateV1::Pressed => (1.0, true),
                _ => (0.0, false),
            };
            let _ = draw_empty(
                surface,
                r,
                &EMPTY,
                1.0,
                0.0,
                lit,
                pressed,
                false,
                look.ground,
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS / 2 + SHOW_MS),
        ShellPartStateV1::Failed => look.within(SHOW_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

// ---- the sample to try: install the first, and empty it again ----------------------------

/// How long the sample's install takes.
const INSTALL_MS: u64 = 1_200;

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    size(th)
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running
        && (look.at_rest_now() || look.since_ms >= INSTALL_MS)
    {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        if !look.at_rest_now() {
            look.since_ms -= INSTALL_MS;
        }
    }
    look
}

/// The button that empties the list again, once something is in it.
fn again(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, "見本を空に戻す");
    let h = scaled(th, 24);
    ShellRect {
        x: r.right() - w - scaled(th, 6),
        y: r.bottom() - h - scaled(th, 4),
        w,
        h,
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    match look.state {
        ShellPartStateV1::Running | ShellPartStateV1::Done => draw_state(surface, r, look),
        _ => {
            let touch = look.touch_of(0);
            let _ = draw_empty(
                surface,
                r,
                &EMPTY,
                1.0,
                0.0,
                widgets::touch_amount(touch, None, false),
                touch == Touch::Pressed,
                false,
                look.ground,
            );
        }
    }
    if look.state == ShellPartStateV1::Done {
        let touch = look.touch_of(0);
        widgets::button(
            surface,
            again(&th, r),
            "見本を空に戻す",
            ButtonLevel::Quiet,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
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
    if !look.trying {
        return out;
    }
    match look.state {
        ShellPartStateV1::Running => {}
        ShellPartStateV1::Done => out.push(again(th, r)),
        _ => out.push(button_rect(th, r, EMPTY.button.unwrap_or(""), 0)),
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if control != 0 {
        return None;
    }
    match try_look(tried, now_ms).state {
        ShellPartStateV1::Running => None,
        ShellPartStateV1::Done => Some(ShellPartsTryV1::start(tried.part, now_ms)),
        _ => Some(tried.going(ShellPartStateV1::Running, now_ms)),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "empty-state",
    group: ShellPartGroupV1::Base,
    name: "空のときの表示",
    role: "何も無いときに、何が無いかと次にできることを一行で示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: INSTALL_MS + MOVE_MS + SHOW_MS,
    try_size: |th| Some(try_size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};
