//! scroll-area（送れる面）: a long list that is moved through — here the
//! lines of a record — with the bar that says where in it the view is.
//! The view glides to where the keys or the bar send it, eased out, and
//! sets off again from where it is when sent again on its way. A shade at
//! an edge says there is more beyond it. The bar widens under the pointer
//! and when held; pressed above or below its thumb it moves a page. Past
//! the end the view gives a little and comes back.
//!
//! This file also holds the bar the group's long lists share.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::Touch;
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, SPRING, ShellPartGroupV1, ShellPartStateV1,
    ShellPartStatusV1, ShellPartsTryV1, kit, scaled,
};
use super::popover::{self, draw_keys, key_rects, ticker_ms};

// ---- the bar ----------------------------------------------------------------------

/// The thumb of a bar in `track` for a view of `shown` of `total` rows
/// that starts `at` rows in.
pub(in super::super) fn thumb(track: ShellRect, shown: f32, total: f32, at: f32) -> ShellRect {
    let total = total.max(shown).max(1.0);
    let h = ((track.h as f32 * shown / total).max(track.w as f32 * 3.0)).min(track.h as f32);
    let room = track.h as f32 - h;
    let most = (total - shown).max(1.0);
    let y = track.y as f32 + room * (at / most).clamp(-0.05, 1.05);
    ShellRect {
        x: track.x,
        y: libm::roundf(y) as i32,
        w: track.w,
        h: libm::roundf(h) as i32,
    }
}

/// Draws the bar: a faint track and its thumb, `wide` (0.0 to 1.0) when
/// the pointer is on it, in the accent when `held`.
pub(in super::super) fn draw_bar(
    surface: &mut Surface<'_>,
    track: ShellRect,
    thumb_r: ShellRect,
    wide: f32,
    held: bool,
    accent: Rgb,
) {
    let th = surface.th;
    let w = scaled(&th, 3) + libm::roundf(scaled(&th, 3) as f32 * wide) as i32;
    let x = track.right() - w;
    if wide > 0.0 {
        paint::fill_round_rect(
            surface,
            ShellRect { x, w, ..track },
            w / 2,
            th.line,
            (14.0 * wide) as u8,
        );
    }
    let color = if held {
        accent
    } else {
        paint::mix(th.ink_faint, th.ink_soft, wide)
    };
    paint::fill_round_rect(
        surface,
        ShellRect {
            x,
            y: thumb_r.y,
            w,
            h: thumb_r.h,
        },
        w / 2,
        color,
        if held {
            230
        } else {
            (140.0 + 80.0 * wide) as u8
        },
    );
}

// ---- the sample: the lines of a record ----------------------------------------------

/// How many lines the record has, and how many the view shows.
const TOTAL: usize = 40;
const SHOWN: usize = 7;

/// The record's line `n`: when, which service, what it did.
fn line(n: usize) -> super::super::super::format::ShellText {
    const WHO: [&str; 4] = ["displayos", "orchestratoros", "ioos", "claude-code"];
    const WHAT: [&str; 6] = [
        "accept4 → EAGAIN",
        "frame 16.6 ms",
        "read 4096 B",
        "exec /usr/bin/rg",
        "net api.anthropic.com:443",
        "write 128 B",
    ];
    let s = 27 + n as u32 / 10;
    let ms = (n as u32 * 137) % 1000;
    super::super::super::format::text(format_args!(
        "09:41:{s:02}.{ms:03}  {:<14} {}",
        WHO[(n * 7) % 4],
        WHAT[(n * 5) % 6]
    ))
}

/// The farthest the view goes.
const MOST: f32 = (TOTAL - SHOWN) as f32;
/// A page.
const PAGE: f32 = (SHOWN - 1) as f32;

/// The view rests when this close and slow, in lines: a fraction of a
/// pixel.
const NEAR: f32 = 0.003;
const SLOW: f32 = 0.03;
/// How fast the view runs on past the end when sent there, in lines a
/// second.
const GIVE: f32 = 9.0;

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 214))
}

fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

fn view(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y + scaled(th, 24),
        w: r.w,
        h: line_h(th) * SHOWN as i32 + scaled(th, 12),
    }
}

fn track(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let v = view(th, r);
    ShellRect {
        x: v.right() - scaled(th, 10),
        y: v.y + scaled(th, 4),
        w: scaled(th, 6),
        h: v.h - scaled(th, 8),
    }
}

const KEYS: [&str; 6] = ["↑", "↓", "PgUp", "PgDn", "Home", "End"];

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 6] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// What the sample shows in `look`.
struct Shown {
    total: usize,
    at: f32,
    to: f32,
    from: f32,
    moved_ms: u64,
    wide: f32,
    held: bool,
}

/// The spring of a state's cell.
fn state_spring(state: ShellPartStateV1) -> Spring {
    match state {
        // Down a page and a half.
        ShellPartStateV1::Running => Spring {
            from: 0.0,
            speed: 0.0,
            to: 10.0,
            at_ms: 0,
        },
        // Sent to the end: it runs on a little and comes back.
        ShellPartStateV1::Done => Spring {
            from: MOST - 4.0,
            speed: GIVE,
            to: MOST,
            at_ms: 0,
        },
        _ => Spring::at_rest(0.0),
    }
}

/// Where the view stands at `now` as `spring` sent it: eased out over
/// `MOVE_MS` from where it was to where it goes, or, sent past an end with
/// a speed, on the spring, which gives a little and comes back.
fn at_of(spring: Spring, now: u64) -> f32 {
    if now == 0 {
        return spring.to;
    }
    if spring.speed == 0.0 {
        let t = ease_out(progress(now.saturating_sub(spring.at_ms), MOVE_MS));
        return spring.from + (spring.to - spring.from) * t;
    }
    if spring.resting(SPRING, now, NEAR, SLOW) {
        spring.to
    } else {
        spring.position(SPRING, now)
    }
}

/// True while the view moves at `now`.
fn gliding(spring: Spring, now: u64) -> bool {
    if now == 0 {
        return false;
    }
    if spring.speed == 0.0 {
        return spring.from != spring.to && now.saturating_sub(spring.at_ms) < MOVE_MS;
    }
    !spring.resting(SPRING, now, NEAR, SLOW)
}

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let spring = look.spring;
        return Shown {
            total: TOTAL,
            at: at_of(spring, clock),
            to: spring.to,
            from: f32::from(look.was) / 16.0,
            moved_ms: if clock == 0 {
                REST
            } else {
                clock.saturating_sub(spring.at_ms)
            },
            wide: (0..2u8)
                .map(|c| match look.touch_of(6 + c) {
                    Touch::Rest => 0.0,
                    _ => 1.0,
                })
                .fold(0.0, f32::max),
            held: false,
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let spring = state_spring(look.state);
    let base = Shown {
        total: TOTAL,
        at: 0.0,
        to: 0.0,
        from: 0.0,
        moved_ms: REST,
        wide: 0.0,
        held: false,
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            wide: look.out(0, TOUCH_MS),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            wide: 1.0,
            held: true,
            ..base
        },
        ShellPartStateV1::Running | ShellPartStateV1::Done => Shown {
            at: at_of(spring, if since == REST { 0 } else { since.max(1) }),
            to: spring.to,
            from: spring.from,
            moved_ms: since,
            wide: 0.0,
            ..base
        },
        ShellPartStateV1::Disabled => Shown { total: 5, ..base },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    // Where the view is, in words: the digits roll to where it goes.
    let cy = r.y + scaled(&th, 10);
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 4),
        th.text_top(cy, 12),
        th.text(12, th.ink).semibold(),
        "KLog2 の記録",
        scaled(&th, 120),
    );
    let style = kit::digits(th.text(11, th.ink_faint));
    let first = |at: f32| libm::roundf(at.clamp(0.0, MOST)) as usize + 1;
    let fits = s.total <= SHOWN;
    if fits {
        let _ = paint::text_right(
            surface,
            r.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            th.text(11, th.ink_faint),
            "全部で 5 行。送るものはありません",
            r.w / 2,
        );
    } else {
        let now = first(s.to);
        let was = first(s.from);
        let total = super::super::super::format::text(format_args!(" 行目 / {TOTAL}"));
        let tail = paint::text_right(
            surface,
            r.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            th.text(11, th.ink_faint),
            total.as_str(),
            scaled(&th, 90),
        );
        let rolling = (s.moved_ms != REST && now != was).then_some(s.moved_ms);
        let words =
            |n: usize| super::super::super::format::text(format_args!("{n}–{}", n + SHOWN - 1));
        kit::ticker(
            surface,
            r.right() - scaled(&th, 4) - tail,
            th.text_top(cy, 11),
            style,
            words(was).as_str(),
            words(now).as_str(),
            5,
            rolling,
            TICKER_MS,
        );
    }
    // The view: the lines in it, moved to where it stands.
    let v = view(&th, r);
    paint::fill_round_rect(surface, v, th.radius(), th.card, th.card_alpha);
    paint::stroke_round_rect(surface, v, th.radius(), th.line, th.line_alpha.max(30));
    let inner = kit::grown(v, -1);
    let lh = line_h(&th);
    let at = s.at;
    popover::clipped(surface, inner, |surface| {
        let top = libm::floorf(at).max(0.0) as usize;
        for n in top.saturating_sub(1)..(top + SHOWN + 2).min(s.total) {
            let y = v.y + scaled(&th, 6) + libm::roundf((n as f32 - at) * lh as f32) as i32;
            let _ = paint::text(
                surface,
                v.x + scaled(&th, 10),
                th.text_top(y + lh / 2, 11),
                kit::digits(th.text(11, if n % 5 == 0 { th.ink } else { th.ink_soft })),
                line(n).as_str(),
                v.w - scaled(&th, 30),
            );
        }
    });
    // The shades at the edges: more above, more below.
    let shade = |surface: &mut Surface<'_>, top: bool, strength: f32| {
        if strength <= 0.0 {
            return;
        }
        let h = scaled(&th, 14);
        for k in 0..h {
            let a = (1.0 - k as f32 / h as f32) * 0.85 * strength.min(1.0);
            let y = if top {
                inner.y + k
            } else {
                inner.bottom() - 1 - k
            };
            paint::blend_rect(
                surface,
                ShellRect {
                    x: inner.x,
                    y,
                    w: inner.w,
                    h: 1,
                },
                th.card,
                (255.0 * a) as u8,
            );
        }
    };
    if !fits {
        shade(surface, true, at.clamp(0.0, 1.0));
        shade(surface, false, (MOST - at).clamp(0.0, 1.0));
        let t = track(&th, r);
        let th_r = thumb(t, SHOWN as f32, TOTAL as f32, at);
        draw_bar(surface, t, th_r, s.wide, s.held, look.live);
    }
    let live = look.trying;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(0), k(1), k(2), k(3), k(4), k(5)],
    );
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let rolling = s.moved_ms != REST && s.moved_ms < ticker_ms(5);
    if look.trying {
        return gliding(look.spring, look.clock_ms) || rolling;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Done => {
            look.moves() && (gliding(state_spring(look.state), look.since_ms.max(1)) || rolling)
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Idle;
    look
}

/// The track above and below the thumb as it will stand: a press there
/// moves a page.
fn track_parts(th: &ShellThemeV1, r: ShellRect, to: f32) -> (ShellRect, ShellRect) {
    let t = track(th, r);
    let th_r = thumb(t, SHOWN as f32, TOTAL as f32, to);
    let wide = ShellRect {
        x: t.x - scaled(th, 4),
        w: t.w + scaled(th, 8),
        ..t
    };
    (
        ShellRect {
            h: th_r.y - t.y,
            ..wide
        },
        ShellRect {
            y: th_r.bottom(),
            h: t.bottom() - th_r.bottom(),
            ..wide
        },
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    for k in keys_at(th, r) {
        out.push(k);
    }
    let (above, below) = track_parts(th, r, look.spring.to);
    // Kept in their places even when there is little of them.
    let at_least = |p: ShellRect, up: bool| {
        if p.h >= 2 {
            p
        } else {
            let t = track(th, r);
            ShellRect {
                y: if up { t.y } else { t.bottom() - 2 },
                h: 2,
                ..p
            }
        }
    };
    out.push(at_least(above, true));
    out.push(at_least(below, false));
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = tried.spring();
    let to = spring.to;
    let target = match control {
        0 => to - 1.0,
        1 => to + 1.0,
        2 | 6 => to - PAGE,
        3 | 7 => to + PAGE,
        4 => 0.0,
        5 => MOST,
        _ => return None,
    };
    let clamped = target.clamp(0.0, MOST);
    // It glides from where it stands now; sent past an end it stands at,
    // it gives a little on the spring before it comes back.
    let give = target != clamped && (to - clamped).abs() < 0.01;
    let next = Spring {
        from: at_of(spring, now_ms),
        speed: if give {
            GIVE * 0.6 * (target - clamped).signum()
        } else {
            0.0
        },
        to: clamped,
        at_ms: now_ms,
    };
    Some(
        ShellPartsTryV1 {
            was: libm::roundf(to * 16.0) as u16,
            ..*tried
        }
        .with_spring(next),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "scroll-area",
    group: ShellPartGroupV1::Overlay,
    name: "送れる面",
    role: "長い一覧（記録の行）を送る面と、今どこかを示す棒。キーや棒への押しで滑らかに送られ、途中で次を押してもその位置から続く。端の先にまだあることを影で示し、端を越えると少したわんで戻る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
