//! hover-card（指で開く説明）: a panel's value that the pointer rests on
//! opens a card that says what the value is, where it comes from and how
//! it went of late. It opens after the pointer has rested a moment, beside
//! the value, above it when there is no room below. Moved to another
//! value while it is open, it goes there and its words make way for the
//! new ones, without shutting in between. While the record is being read
//! a light passes over the lines still to come; read, they come up one
//! after another.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, RISE_PX, SHEEN_MS, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS, ease_out,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::{sheen, stagger};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::popover::{
    Align, Side, draw_keys, float, key_rects, open_at, outside, place, sent, swing, swing_moving,
    swinging,
};

/// How long the pointer rests on a value before its card opens.
pub(in super::super) const REST_MS: u64 = 450;

/// `a` to `b`, `t` of the way.
pub(in super::super) fn between(a: ShellRect, b: ShellRect, t: f32) -> ShellRect {
    let t = t.clamp(0.0, 1.0);
    let lerp = |p: i32, q: i32| p + libm::roundf((q - p) as f32 * t) as i32;
    ShellRect {
        x: lerp(a.x, b.x),
        y: lerp(a.y, b.y),
        w: lerp(a.w, b.w),
        h: lerp(a.h, b.h),
    }
}

/// A bar that stands for a line still to be read, with the light that
/// passes over what is still working (`motion::sheen`) `elapsed_ms` in.
pub(in super::super) fn reading_bar(
    surface: &mut Surface<'_>,
    bar: ShellRect,
    x0: i32,
    width: i32,
    elapsed_ms: Option<u64>,
) {
    let th = surface.th;
    let radius = bar.h / 2;
    paint::fill_round_rect(surface, bar, radius, th.line, 26);
    let Some(elapsed) = elapsed_ms else {
        return;
    };
    let w = width.max(1) as f32;
    let center = sheen::center(w, elapsed, SHEEN_MS);
    for x in bar.x + radius..bar.right() - radius {
        let light = sheen::strength((x - x0) as f32 + 0.5, center, w);
        if light > 0.0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    x,
                    y: bar.y,
                    w: 1,
                    h: bar.h,
                },
                th.line,
                (70.0 * light) as u8,
            );
        }
    }
}

// ---- the sample: a panel of measured values ------------------------------------------

/// A value of the panel and what its card says.
struct Measured {
    name: &'static str,
    value: &'static str,
    unit: &'static str,
    what: &'static str,
    from: &'static str,
    /// The last minute, every five seconds.
    trace: [u16; 12],
}

const VALUES: [Measured; 3] = [
    Measured {
        name: "accept4（毎秒）",
        value: "5,012",
        unit: "回",
        what: "displayos が接続を待って呼んだ回数",
        from: "KLog2 の syscall の記録",
        trace: [
            4_620, 4_810, 4_700, 4_950, 5_080, 4_990, 5_120, 5_040, 4_930, 5_010, 5_090, 5_012,
        ],
    },
    Measured {
        name: "displayos の CPU",
        value: "0.42",
        unit: "コア",
        what: "描画と入力のサービスが使った時間",
        from: "スケジューラの数え",
        trace: [31, 35, 40, 38, 44, 47, 41, 39, 43, 45, 40, 42],
    },
    Measured {
        name: "入力から描画",
        value: "9.4",
        unit: "ms",
        what: "キーを押してから画面に出るまで",
        from: "入力と描画の印の差（p95）",
        trace: [102, 96, 91, 99, 94, 88, 97, 93, 95, 90, 92, 94],
    },
];

const KEYS: [&str; 1] = ["Esc"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 360), scaled(th, 226))
}

fn panel(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        h: r.h - scaled(th, 30),
        ..r
    }
}

/// The line of value `at`: the first at the top, the last at the bottom,
/// where its card has no room under it.
fn row(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let p = panel(th, r);
    let h = scaled(th, 28);
    let top = p.y + scaled(th, 30);
    let ys = [top, top + scaled(th, 30), p.bottom() - scaled(th, 8) - h];
    ShellRect {
        x: p.x + scaled(th, 12),
        y: ys[at.min(2)],
        w: p.w - scaled(th, 24),
        h,
    }
}

/// The value's words: what the pointer rests on.
fn value_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let line = row(th, r, at);
    let m = &VALUES[at];
    let style = kit::digits(th.text(13, [0; 3]));
    let unit = th.text(11, [0; 3]);
    let w = paint::measure(m.value, style) + scaled(th, 4) + paint::measure(m.unit, unit);
    let h = scaled(th, 20);
    ShellRect {
        x: line.right() - w - scaled(th, 2),
        y: line.y + (line.h - h) / 2,
        w: w + scaled(th, 4),
        h,
    }
}

fn card_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 232), scaled(th, 104))
}

/// Where the card of value `at` goes, and on which side.
fn card_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> (ShellRect, Side) {
    place(
        value_rect(th, r, at),
        card_size(th),
        kit::grown(panel(th, r), -scaled(th, 2)),
        Side::Below,
        Align::End,
        scaled(th, 8),
    )
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 1] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// How the card's record stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Record {
    /// Being read, the light `elapsed_ms` into its passing (`None`: still).
    Reading(Option<u64>),
    /// Read, its lines up `since_ms` ago.
    Read(u64),
    /// It could not be read.
    Unread,
}

/// What the sample shows in `look`.
struct Shown {
    /// The value the card is on, and the one it moves from, `t` of the way.
    on: Option<usize>,
    from: Option<usize>,
    t: f32,
    open: f32,
    opened: bool,
    record: Record,
    /// The value the pointer rests on in a state's cell, `lit` of the way.
    resting: Option<(usize, f32)>,
    disabled: bool,
}

/// In a state's cell, the value the pointer rests on.
const SHOWN_AT: usize = 0;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    if look.trying {
        let on = (look.value & 3) as usize;
        let from = ((look.value >> 2) & 3) as usize;
        let t = if clock == 0 {
            1.0
        } else {
            look.value_out(MOVE_MS)
        };
        return Shown {
            on: (on < 3).then_some(on),
            from: (from < 3 && from != on && t < 1.0).then_some(from),
            t,
            open: open_at(look.spring, clock),
            opened: look.spring.to > 0.0,
            record: Record::Read(REST),
            resting: None,
            disabled: false,
        };
    }
    let since = if clock == 0 { REST } else { look.since_ms };
    let base = Shown {
        on: Some(SHOWN_AT),
        from: None,
        t: 1.0,
        open: 0.0,
        opened: false,
        record: Record::Read(REST),
        resting: None,
        disabled: false,
    };
    match look.state {
        // The pointer comes to rest; a moment later the card opens.
        ShellPartStateV1::Hover => Shown {
            open: swing(look, true, REST_MS),
            opened: true,
            resting: Some((SHOWN_AT, look.out(0, TOUCH_MS))),
            ..base
        },
        ShellPartStateV1::Running => Shown {
            open: swing(look, true, 0),
            opened: true,
            record: Record::Reading((clock != 0).then_some(clock)),
            resting: Some((SHOWN_AT, 1.0)),
            ..base
        },
        ShellPartStateV1::Done => Shown {
            open: 1.0,
            opened: true,
            record: Record::Read(since),
            resting: Some((SHOWN_AT, 1.0)),
            ..base
        },
        ShellPartStateV1::Failed => Shown {
            open: 1.0,
            opened: true,
            record: Record::Unread,
            resting: Some((SHOWN_AT, 1.0)),
            ..base
        },
        ShellPartStateV1::Disabled => Shown {
            on: None,
            disabled: true,
            resting: Some((SHOWN_AT, look.out(0, TOUCH_MS))),
            ..base
        },
        _ => Shown { on: None, ..base },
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
    let p = panel(&th, r);
    widgets::card(surface, p);
    let _ = paint::text(
        surface,
        p.x + scaled(&th, 12),
        th.text_top(p.y + scaled(&th, 16), 11),
        th.text(11, th.ink_faint),
        "システム",
        p.w / 2,
    );
    for (at, m) in VALUES.iter().enumerate() {
        let line = row(&th, r, at);
        let cy = line.y + line.h / 2;
        let _ = paint::text(
            surface,
            line.x,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            m.name,
            line.w / 2,
        );
        let v = value_rect(&th, r, at);
        // The value the pointer rests on, or the card is on, is lit.
        let lit = match s.resting {
            Some((on, lit)) if on == at => lit,
            _ if look.trying && s.opened && s.on == Some(at) => 1.0,
            _ if look.trying => match look.touch_of(at as u8) {
                Touch::Rest => 0.0,
                _ => 1.0,
            },
            _ => 0.0,
        };
        let no_record = s.disabled && at == SHOWN_AT;
        if lit > 0.0 && !no_record {
            paint::fill_round_rect(surface, v, 4, th.line, (18.0 * lit) as u8);
        }
        let style = kit::digits(th.text(13, if no_record { th.ink_soft } else { th.ink }));
        let x = v.x + scaled(&th, 2);
        let w = paint::text(surface, x, th.text_top(cy, 13), style, m.value, v.w);
        let unit_x = x + w + scaled(&th, 4);
        let _ = paint::text(
            surface,
            unit_x,
            th.text_top(cy + 1, 11),
            th.text(11, th.ink_faint),
            m.unit,
            v.right() - unit_x,
        );
        // A value with a card has a dotted line under it.
        if !no_record {
            let y = v.bottom() - 1;
            let mut dx = v.x + scaled(&th, 2);
            while dx < v.right() - scaled(&th, 2) {
                paint::blend_rect(
                    surface,
                    ShellRect {
                        x: dx,
                        y,
                        w: 2,
                        h: 1,
                    },
                    th.ink_faint,
                    (140.0 + 100.0 * lit) as u8,
                );
                dx += 4;
            }
        } else {
            let _ = paint::text_right(
                surface,
                v.x - scaled(&th, 10),
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                "記録なし",
                scaled(&th, 80),
            );
        }
    }
    let esc = (look.trying && s.opened).then_some(3u8);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[esc],
    );
    let Some(on) = s.on else {
        return;
    };
    if s.open <= 0.0 {
        return;
    }
    // Where the card stands: on its way from the value it was on.
    let (to_rect, side) = card_rect(&th, r, on);
    let to_tip = {
        let v = value_rect(&th, r, on);
        v.x + v.w / 2
    };
    let (rect, tip) = match s.from {
        Some(from) => {
            let (from_rect, _) = card_rect(&th, r, from);
            let from_tip = {
                let v = value_rect(&th, r, from);
                v.x + v.w / 2
            };
            (
                between(from_rect, to_rect, s.t),
                from_tip + libm::roundf((to_tip - from_tip) as f32 * s.t) as i32,
            )
        }
        None => (to_rect, to_tip),
    };
    let ground = look.ground;
    float(surface, rect, side, s.open, Some(tip), |surface, at| {
        draw_card(surface, at, on, s.from, s.t, s.record, ground);
    });
}

/// What the card holds: what the value is, its trace and where it comes
/// from; while the record is being read, bars with the light over them.
fn draw_card(
    surface: &mut Surface<'_>,
    at: ShellRect,
    on: usize,
    from: Option<usize>,
    t: f32,
    record: Record,
    _ground: Rgb,
) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let inner = kit::grown(at, -1);
    let m = &VALUES[on];
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let old = from.map(|f| &VALUES[f]);
    let line =
        |surface: &mut Surface<'_>, y: i32, px: u16, color: Rgb, new: &str, was: Option<&str>| {
            let style = th.text(px, color);
            let clip = ShellRect {
                x: at.x + pad,
                y: y - 2,
                w: at.w - pad * 2,
                h: kit::line_h(style) + 4,
            };
            kit::text_swap(
                surface,
                kit::intersect(clip, inner),
                at.x + pad,
                y,
                was.filter(|w| *w != new).map(|w| (w, style)),
                (new, style),
                t,
                travel,
                th.card,
            );
        };
    line(
        surface,
        at.y + scaled(&th, 10),
        12,
        th.ink,
        m.name,
        old.map(|o| o.name),
    );
    match record {
        Record::Reading(elapsed) => {
            let x0 = at.x + pad;
            let width = at.w - pad * 2;
            for (k, w) in [width, width * 3 / 4, width / 2].iter().enumerate() {
                let bar = ShellRect {
                    x: x0,
                    y: at.y + scaled(&th, 34) + k as i32 * scaled(&th, 18),
                    w: *w,
                    h: scaled(&th, 8),
                };
                reading_bar(surface, bar, x0, width, elapsed);
            }
        }
        Record::Unread => {
            let _ = paint::text(
                surface,
                at.x + pad,
                th.text_top(at.y + scaled(&th, 44), 12),
                th.text(12, th.attention),
                "記録を読めませんでした",
                at.w - pad * 2,
            );
            let _ = paint::text(
                surface,
                at.x + pad,
                th.text_top(at.y + scaled(&th, 64), 11),
                th.text(11, th.ink_faint),
                "KLog2 の置き場が外れています",
                at.w - pad * 2,
            );
        }
        Record::Read(since) => {
            // The lines come up one after another.
            let rise = |k: usize| {
                if since == REST {
                    (0, 1.0)
                } else {
                    let p = ease_out(stagger::stagger(since, k, STAGGER_MS, SHOW_MS));
                    let (dy, strength) = stagger::rise(p, RISE_PX * th.font_scale as f32 / 100.0);
                    (libm::roundf(dy) as i32, strength)
                }
            };
            let (dy, a) = rise(0);
            if a > 0.0 {
                line(
                    surface,
                    at.y + scaled(&th, 30) + dy,
                    11,
                    kit::faded(th.card, th.ink_soft, a),
                    m.what,
                    old.map(|o| o.what),
                );
            }
            let (dy, a) = rise(1);
            if a > 0.0 {
                let spark = ShellRect {
                    x: at.x + pad,
                    y: at.y + scaled(&th, 50) + dy,
                    w: at.w - pad * 2,
                    h: scaled(&th, 22),
                };
                // The trace from a little under its lowest to a little
                // over its highest, so that its changes show.
                let max = m.trace.iter().copied().max().unwrap_or(1);
                let min = m.trace.iter().copied().min().unwrap_or(0);
                let span = (max - min).max(1);
                let shifted = m.trace.map(|v| v - min + span / 3);
                let color = kit::faded(th.card, th.brand, a);
                paint::sparkline(
                    surface,
                    spark,
                    &shifted,
                    u32::from(span) * 3 / 2,
                    color,
                    None,
                    None,
                );
            }
            let (dy, a) = rise(2);
            if a > 0.0 {
                line(
                    surface,
                    at.bottom() - scaled(&th, 22) + dy,
                    11,
                    kit::faded(th.card, th.ink_faint, a),
                    m.from,
                    old.map(|o| o.from),
                );
            }
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return swinging(look.spring, look.clock_ms) || look.value_within(MOVE_MS);
    }
    let lines = stagger::stagger_total(3, STAGGER_MS, SHOW_MS);
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS) || swing_moving(look, true, REST_MS),
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(lines),
        ShellPartStateV1::Disabled => look.within(TOUCH_MS),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.value == 0 {
        look.value = 0xF;
    }
    look.state = if tried.spring_to > 0 {
        ShellPartStateV1::Done
    } else {
        ShellPartStateV1::Idle
    };
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let s = shown(look);
    if !look.trying {
        return out;
    }
    for at in 0..VALUES.len() {
        out.push(value_rect(th, r, at));
    }
    if s.opened {
        let [esc] = keys_at(th, r);
        out.push(esc);
        out.push(outside(r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = tried.spring();
    let open = tried.spring_to > 0;
    let on = if tried.value == 0 { 3 } else { tried.value & 3 };
    let shut = || {
        tried
            .going(ShellPartStateV1::Idle, now_ms)
            .with_spring(sent(spring, false, now_ms))
    };
    match control {
        0..=2 => {
            let at = u16::from(control);
            if open && at == on {
                return Some(shut());
            }
            if open {
                // It goes to the other value, its words making way.
                return Some(ShellPartsTryV1 {
                    value: 0x8000 | at | (on << 2),
                    changed_ms: now_ms,
                    ..*tried
                });
            }
            Some(
                ShellPartsTryV1 {
                    value: 0x8000 | at | (3 << 2),
                    changed_ms: 0,
                    ..tried.going(ShellPartStateV1::Done, now_ms)
                }
                .with_spring(sent(spring, true, now_ms)),
            )
        }
        3 | 4 if open => Some(shut()),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "hover-card",
    group: ShellPartGroupV1::Overlay,
    name: "指で開く説明",
    role: "パネルの値に指を置くと、少し待ってから、何の値か・最近の推移・出どころを示すカードが開く。別の値へ移ると、閉じずにそこへ動いて言葉が入れ替わる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};
