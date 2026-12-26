//! tips-panel（使い方のヒント）: the next thing that can be done, one at a
//! time, each with why it shows now — the state it comes from (not logged
//! in, a package missing, a view never opened) — and the command or keys
//! that do it. The arrows step through the tips, the words making way for
//! the next; closed, it says where the tips come back from.
//!
//! The tips come from the state of the machine: a tip whose reason is gone
//! is not shown. The part draws the tips it is given.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::kbd;
use super::super::base::text_field::{eased, landed, value_since};
use super::super::motion::swap;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How a tip is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum How<'a> {
    /// A command typed in the terminal.
    Command(&'a str),
    /// Keys pressed together.
    Keys(&'a [&'a str]),
}

/// A tip: why it shows now, how it is done, what that does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Tip<'a> {
    pub because: &'a str,
    pub how: How<'a>,
    pub does: &'a str,
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

/// How a tip is done, from `x` with its middle at `cy`, `strength` of the
/// way in. Returns where it ends.
fn draw_how(
    surface: &mut Surface<'_>,
    x: i32,
    cy: i32,
    how: How<'_>,
    strength: f32,
    accent: Rgb,
    ground: Rgb,
) -> i32 {
    let th = surface.th;
    match how {
        How::Command(command) => {
            let style = kit::digits(th.text(12, kit::faded(ground, th.term_ink, strength)));
            let prompt = kit::digits(th.text(12, kit::faded(ground, th.term_prompt, strength)));
            let pw = paint::measure("$", prompt);
            let gap = scaled(&th, 5);
            let w = scaled(&th, 7) + pw + gap + paint::measure(command, style) + scaled(&th, 8);
            let chip = ShellRect {
                x,
                y: cy - scaled(&th, 10),
                w,
                h: scaled(&th, 20),
            };
            paint::fill_round_rect(
                surface,
                chip,
                scaled(&th, 5),
                th.line,
                (18.0 * strength) as u8,
            );
            paint::stroke_round_rect(
                surface,
                chip,
                scaled(&th, 5),
                th.line,
                (f32::from(th.line_alpha.max(40)) * strength) as u8,
            );
            let px = x + scaled(&th, 7);
            let _ = paint::text(surface, px, th.text_top(cy, 12), prompt, "$", pw + 1);
            let _ = paint::text(
                surface,
                px + pw + gap,
                th.text_top(cy, 12),
                style,
                command,
                w,
            );
            x + w
        }
        How::Keys(keys) => {
            if strength < 0.5 {
                return x;
            }
            let chord: [&[&str]; 1] = [keys];
            x + kbd::draw_chords(surface, x, cy, &chord, |_| 0.0, false, accent)
        }
    }
}

/// A tip in `r`, `strength` of the way in, moved `dy` down.
fn draw_tip(
    surface: &mut Surface<'_>,
    r: ShellRect,
    tip: &Tip<'_>,
    strength: f32,
    dy: i32,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    if strength <= 0.0 {
        return;
    }
    let x = r.x + scaled(&th, 4);
    let because_cy = r.y + scaled(&th, 10) + dy;
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(because_cy, 11),
        th.text(11, kit::faded(ground, th.ink_faint, strength)),
        tip.because,
    );
    let how_cy = because_cy + scaled(&th, 26);
    kit::inside(surface, r, |surface, at| {
        let (ox, oy) = (at.x - r.x, at.y - r.y);
        let end = draw_how(
            surface,
            x + ox,
            how_cy + oy,
            tip.how,
            strength,
            accent,
            ground,
        );
        let _ = paint::text(
            surface,
            end + scaled(&th, 8),
            th.text_top(how_cy + oy, 12),
            th.text(12, kit::faded(ground, th.ink, strength)),
            tip.does,
            (at.right() - end - scaled(&th, 8)).max(0),
        );
    });
}

// ---- the sample: tips from the state of this machine -----------------------------------

const TIPS: [Tip<'static>; 3] = [
    Tip {
        because: "Claude Code にまだログインしていません",
        how: How::Command("claude /login"),
        does: "URL を Mac で開く",
    },
    Tip {
        because: "rg（ripgrep）が入っていません",
        how: How::Command("pkg add ripgrep"),
        does: "権限を見てから入れる",
    },
    Tip {
        because: "部品の一覧をまだ開いていません",
        how: How::Keys(&["Ctrl", "P"]),
        does: "「部品の一覧」と打つ",
    },
];
const CLOSE: &str = "もう出さない";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (width(th), head_h(th) + scaled(th, 52) + scaled(th, 30))
}

fn arrows(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let w = scaled(th, 20);
    let h = scaled(th, 20);
    let y = r.y + (head_h(th) - h) / 2;
    [
        ShellRect {
            x: r.right() - w * 2 - scaled(th, 30),
            y,
            w,
            h,
        },
        ShellRect {
            x: r.right() - w,
            y,
            w,
            h,
        },
    ]
}

fn close_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, CLOSE);
    let h = scaled(th, 24);
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.bottom() - h - scaled(th, 2),
        w,
        h,
    }
}

fn draw_arrow(surface: &mut Surface<'_>, r: ShellRect, left: bool, lit: f32, held: bool) {
    let th = surface.th;
    if lit > 0.0 || held {
        let wash = if held {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let ink = paint::mix(th.ink_faint, th.ink, lit);
    let (cx, cy) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
    let arm = scaled(&th, 4) as f32;
    let dir = if left { 1.0 } else { -1.0 };
    paint::line(
        surface,
        (cx + dir * arm * 0.5, cy - arm),
        (cx - dir * arm * 0.5, cy),
        1.4,
        ink,
        255,
    );
    paint::line(
        surface,
        (cx - dir * arm * 0.5, cy),
        (cx + dir * arm * 0.5, cy + arm),
        1.4,
        ink,
        255,
    );
}

/// What the sample shows.
struct Panel {
    at: usize,
    /// The tip before and how far the change is, and which way it went.
    was: Option<(usize, f32, bool)>,
    lit: [f32; 3],
    held: Option<usize>,
    /// Closed, how far, and since when its check lands.
    closed: Option<(f32, Option<u64>)>,
}

fn draw_panel(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, p: &Panel) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    if let Some((t, since)) = p.closed {
        // Closed: one line says where the tips come back from.
        let size = scaled(&th, 11);
        kit::mark(
            surface,
            x as f32,
            (cy - size / 2) as f32,
            size as f32,
            kit::Mark::Check,
            landed(since),
            th.ok,
        );
        let _ = paint::text(
            surface,
            x + size + scaled(&th, 6),
            th.text_top(cy, 11),
            th.text(11, kit::faded(ground, th.ink_soft, t)),
            "ヒントを閉じました。設定の「ヒント」で戻せます",
            r.w - size - scaled(&th, 14),
        );
        if t >= 1.0 {
            return;
        }
    }
    let open = p.closed.map_or(1.0, |(t, _)| 1.0 - t);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, kit::faded(ground, th.ink_faint, open)),
        "次にできること",
        r.w / 2,
    );
    let count = format::text(format_args!("{} / {}", p.at + 1, TIPS.len()));
    let a = arrows(&th, r);
    let count_style = kit::digits(th.text(11, kit::faded(ground, th.ink_faint, open)));
    let cw = paint::measure(count.as_str(), count_style);
    let mid = (a[0].right() + a[1].x) / 2;
    let _ = paint::text(
        surface,
        mid - cw / 2,
        th.text_top(cy, 11),
        count_style,
        count.as_str(),
        cw + 1,
    );
    if open >= 1.0 {
        draw_arrow(surface, a[0], true, p.lit[0], p.held == Some(0));
        draw_arrow(surface, a[1], false, p.lit[1], p.held == Some(1));
    }
    let body = ShellRect {
        x: r.x,
        y: r.y + head_h(&th),
        w: r.w,
        h: scaled(&th, 52),
    };
    match p.was.filter(|(_, t, _)| *t < 1.0) {
        Some((was, t, forward)) => {
            // The tip makes way for the next: up and out, the next up into
            // its place (down, going back). The tips are taller than a
            // label, so the one goes before the other comes.
            let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 1.4;
            let place = swap::swap(t, travel);
            let dir = if forward { 1.0 } else { -1.0 };
            let (old_s, new_s) = ((1.0 - 2.0 * t).max(0.0), (2.0 * t - 1.0).max(0.0));
            draw_tip(
                surface,
                body,
                &TIPS[was],
                old_s * open,
                libm::roundf(place.old_dy * dir) as i32,
                look.live,
                ground,
            );
            draw_tip(
                surface,
                body,
                &TIPS[p.at],
                new_s * open,
                libm::roundf(place.new_dy * dir) as i32,
                look.live,
                ground,
            );
        }
        None => draw_tip(surface, body, &TIPS[p.at], open, 0, look.live, ground),
    }
    if open >= 1.0 {
        widgets::button(
            surface,
            close_rect(&th, r),
            CLOSE,
            ButtonLevel::Quiet,
            p.lit[2],
            p.held == Some(2),
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut p = Panel {
        at: 0,
        was: None,
        lit: [0.0; 3],
        held: None,
        closed: None,
    };
    match look.state {
        ShellPartStateV1::Hover => p.lit[1] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            p.held = Some(1);
            p.at = 1;
            p.was = Some((0, look.out(0, MOVE_MS), true));
        }
        ShellPartStateV1::Done => {
            p.closed = Some((look.out(0, MOVE_MS), t.filter(|t| *t < kit::MARK_MS)));
        }
        _ => {}
    }
    draw_panel(surface, r, look, &p);
}

// ---- the sample to try: step through the tips, close them ------------------------------

/// The sample's value: the tip shown (two bits), and closed.
const CLOSED: u16 = 4;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let t = eased(since, 0, MOVE_MS);
    let (at, at_was) = (usize::from(v & 3), usize::from(was & 3));
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    let closed = (v & CLOSED != 0).then(|| {
        if was & CLOSED == 0 {
            (t, since)
        } else {
            (1.0, None)
        }
    });
    draw_panel(
        surface,
        r,
        look,
        &Panel {
            at,
            was: (at != at_was && since.is_some()).then_some((at_was, t, at > at_was)),
            lit: [look.lit(0), look.lit(1), look.lit(2)],
            held,
            closed,
        },
    );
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

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        if look.value & CLOSED != 0 {
            // Closed, its one line opens the tips again.
            out.push(ShellRect { h: head_h(th), ..r });
        } else {
            let a = arrows(th, r);
            out.push(a[0]);
            out.push(a[1]);
            out.push(close_rect(th, r));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let at = v & 3;
    let last = TIPS.len() as u16 - 1;
    let next = if v & CLOSED != 0 {
        v & !CLOSED
    } else {
        match control {
            0 if at > 0 => at - 1,
            1 if at < last => at + 1,
            0 => last,
            1 => 0,
            2 => v | CLOSED,
            _ => return None,
        }
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tips-panel",
    group: ShellPartGroupV1::Chat,
    name: "使い方のヒント",
    role: "次にできることを、今の状態から出た理由（ログインしていない、パッケージが無い）と、するためのコマンドやキーとともに 1 つずつ示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
