//! scheduled-runs（予定の実行）: the runs that start by themselves at
//! night — measuring, making and comparing candidates, putting the results
//! together for the morning, clearing old generations — a row each with
//! when it runs and how it went last. A switch turns a row on or off: its
//! knob slides and the line under the name says when it runs next or that
//! it is off. "今すぐ" runs one at once: a ring turns while it runs and a
//! mark is drawn when it ends.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{button, button_off, swap_words, text_fit, touch};

/// One run on the schedule.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Planned<'a> {
    pub what: &'a str,
    /// When it runs, in words.
    pub when: &'a str,
    /// How it went last.
    pub last: &'a str,
    pub on: bool,
}

const PLANNED: [Planned<'static>; 4] = [
    Planned {
        what: "accept4 と待機中の CPU を測る",
        when: "毎晩 22:30",
        last: "前回 成功（4 分）",
        on: true,
    },
    Planned {
        what: "候補を作り、複製した VM で比べる",
        when: "毎晩 23:00",
        last: "前回 成功（5 時間 10 分）",
        on: true,
    },
    Planned {
        what: "夜間の結果を「改善の記録」にまとめる",
        when: "毎朝 06:30",
        last: "前回 成功（1 分）",
        on: true,
    },
    Planned {
        what: "古い世代を片付ける（3 つ残す）",
        when: "毎週 日曜 03:00",
        last: "前回 成功（12 秒）",
        on: false,
    },
];

/// How long a run started at once takes in the sample to try.
const NOW_MS: u64 = 1_500;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 410),
        head_h(th) + row_h(th) * PLANNED.len() as i32 + scaled(th, 6),
    )
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 38)
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 38)
}

/// What a control is: a row's switch or its "今すぐ".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Switch,
    Now,
}

/// How a row stands in `look`: on or off, whether it switched lately, and
/// a run started at once (since how long ago).
#[derive(Clone, Copy, Debug)]
struct Row {
    on: bool,
    switched_ms: Option<u64>,
    run: Option<u64>,
    failed: bool,
}

fn row(look: &PartLook, at: usize) -> Row {
    let default = PLANNED[at].on;
    if !look.trying {
        let state = look.state;
        return Row {
            on: default,
            switched_ms: None,
            run: (at == 0 && matches!(state, ShellPartStateV1::Running | ShellPartStateV1::Done))
                .then(|| {
                    if state == ShellPartStateV1::Done {
                        look.since_ms.saturating_add(NOW_MS)
                    } else {
                        // Still running, however long it has been.
                        0
                    }
                }),
            failed: at == 1 && state == ShellPartStateV1::Failed,
        };
    }
    let flip = 1u16 << at;
    let run = 1u16 << (at + 4);
    let fresh = |bit: u16| look.value & bit != look.was & bit;
    let ago = if look.value_since_ms == REST {
        REST
    } else {
        look.value_since_ms
    };
    Row {
        on: default ^ (look.value & flip != 0),
        switched_ms: fresh(flip).then_some(ago),
        run: (look.value & run != 0).then(|| if fresh(run) { ago } else { REST }),
        failed: false,
    }
}

fn controls_of(
    th: &ShellThemeV1,
    r: ShellRect,
    look: &PartLook,
) -> ([(ShellRect, usize, Kind); 8], usize) {
    let mut out = [(ShellRect::EMPTY, 0, Kind::Switch); 8];
    let mut n = 0;
    for at in 0..PLANNED.len() {
        let (sw, now) = places(th, r, at);
        out[n] = (sw, at, Kind::Switch);
        n += 1;
        let one = row(look, at);
        if !one.run.is_some_and(|ago| ago < NOW_MS) {
            out[n] = (now, at, Kind::Now);
            n += 1;
        }
    }
    (out, n)
}

/// Where row `at`'s switch and its "今すぐ" stand.
fn places(th: &ShellThemeV1, r: ShellRect, at: usize) -> (ShellRect, ShellRect) {
    let pad = scaled(th, 12);
    let rh = row_h(th);
    let y = r.y + head_h(th) + at as i32 * rh;
    let sw = ShellRect {
        x: r.x + pad,
        y: y + (rh - scaled(th, 18)) / 2,
        w: scaled(th, 32),
        h: scaled(th, 18),
    };
    let bw = widgets::button_width(th, "今すぐ");
    let bh = scaled(th, 24);
    (
        sw,
        ShellRect {
            x: r.right() - pad - bw,
            y: y + (rh - bh) / 2,
            w: bw,
            h: bh,
        },
    )
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

/// A switch in `r`, on `on_t` of the way (0.0 off, 1.0 on), lit `lit`.
pub(in super::super) fn draw_switch(
    surface: &mut Surface<'_>,
    r: ShellRect,
    on_t: f32,
    lit: f32,
    accent: Rgb,
    enabled: bool,
) {
    let th = surface.th;
    let on_t = on_t.clamp(0.0, 1.0);
    let radius = r.h / 2;
    let off_ground = th.line;
    paint::fill_round_rect(surface, r, radius, off_ground, (28.0 + 14.0 * lit) as u8);
    if on_t > 0.0 && enabled {
        paint::fill_round_rect(surface, r, radius, accent, (255.0 * on_t) as u8);
    }
    paint::stroke_round_rect(surface, r, radius, th.line, th.line_alpha.max(40) / 2);
    let knob_r = (r.h as f32 - 6.0) / 2.0;
    let x0 = r.x as f32 + 3.0 + knob_r;
    let x1 = r.right() as f32 - 3.0 - knob_r;
    let cx = x0 + (x1 - x0) * on_t;
    // Light on the dark track when off, the card's color on the accent.
    let knob = if enabled {
        paint::mix(th.ink, th.card, on_t)
    } else {
        th.ink_dim
    };
    paint::fill_circle(surface, cx, (r.y + r.h / 2) as f32, knob_r, knob, 255);
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let head_cy = r.y + pad + scaled(&th, 6);
    let title_w = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "予定の実行",
        r.w / 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, if disabled { th.attention } else { th.ink_faint }),
        if disabled {
            "夜間の実行を止めています"
        } else {
            "次は 今夜 22:30"
        },
        r.w - pad * 3 - title_w,
    );
    let rh = row_h(&th);
    let (controls, n) = controls_of(&th, r, look);
    let control_of = |at: usize, kind: Kind| {
        controls[..n]
            .iter()
            .position(|(_, row, k)| *row == at && *k == kind)
            .map(|c| c as u8)
    };
    for (at, plan) in PLANNED.iter().enumerate() {
        let one = row(look, at);
        let (sw, now) = places(&th, r, at);
        let y = r.y + head_h(&th) + at as i32 * rh;
        if at > 0 {
            paint::blend_rect(
                surface,
                ShellRect {
                    x: r.x + pad,
                    y,
                    w: r.w - pad * 2,
                    h: 1,
                },
                th.line,
                th.line_alpha.max(30) / 3,
            );
        }
        let on_t = match one.switched_ms {
            Some(ago) if ago != REST && look.clock_ms != 0 => {
                let t = ease_out(super::super::motion::progress(ago, MOVE_MS));
                if one.on { t } else { 1.0 - t }
            }
            _ => f32::from(u8::from(one.on)),
        };
        let (lit, _) = control_of(at, Kind::Switch).map_or((0.0, false), |c| touch(look, c));
        draw_switch(
            surface,
            sw,
            on_t,
            if disabled { 0.0 } else { lit },
            look.live,
            !disabled,
        );
        // What runs, and when.
        let x = sw.right() + scaled(&th, 12);
        let right = now.x - scaled(&th, 10);
        let active = one.on && !disabled;
        let _ = text_fit(
            surface,
            x,
            y + scaled(&th, 5),
            th.text(12, if active { th.ink } else { th.ink_soft }),
            plan.what,
            right - x,
        );
        let sub_y = y + scaled(&th, 21);
        let sub_style = th.text(11, if active { th.ink_faint } else { th.ink_dim });
        let running = one.run.filter(|ago| *ago < NOW_MS);
        let just_ran = one.run.filter(|ago| *ago >= NOW_MS);
        let sub = match (running, just_ran, one.failed) {
            (Some(_), _, _) => "実行中 · 今すぐ実行した分",
            (_, Some(_), _) => "今 成功（1.5 秒） · 次は予定どおり",
            (_, _, true) => "前回 失敗: 複製した VM が起動しない",
            _ if !one.on => "止めています",
            _ => "",
        };
        let sub_style = if one.failed {
            th.text(11, th.attention)
        } else {
            sub_style
        };
        let mut sx = x;
        if just_ran.is_some() {
            let size = scaled(&th, 10) as f32;
            let mut ended = *look;
            ended.since_ms =
                just_ran.map_or(REST, |ago| if ago == REST { REST } else { ago - NOW_MS });
            kit::mark(
                surface,
                sx as f32,
                (sub_y + scaled(&th, 2)) as f32,
                size,
                kit::Mark::Check,
                kit::mark_drawn(&ended),
                th.ok,
            );
            sx += scaled(&th, 14);
        }
        let words = if sub.is_empty() { None } else { Some(sub) };
        let plain =
            super::super::super::format::text(format_args!("{} · {}", plan.when, plan.last));
        let shown = words.unwrap_or(plain.as_str());
        let old = one
            .switched_ms
            .filter(|ago| *ago != REST && *ago < MOVE_MS && look.clock_ms != 0);
        let clip = ShellRect {
            x: sx,
            y: sub_y - scaled(&th, 2),
            w: right - sx,
            h: kit::line_h(sub_style) + scaled(&th, 4),
        };
        if old.is_some() {
            let before = if one.on {
                "止めています"
            } else {
                plain.as_str()
            };
            let t = ease_out(super::super::motion::progress(old.unwrap_or(0), MOVE_MS));
            swap_words(
                surface,
                clip,
                sx,
                sub_y,
                Some(before),
                shown,
                sub_style,
                t,
                look.ground,
            );
        } else {
            let _ = text_fit(surface, sx, sub_y, sub_style, shown, right - sx);
        }
        // "今すぐ", or the ring of the run it started.
        match running {
            Some(ago) => {
                let size = scaled(&th, 14) as f32;
                let spin = if look.clock_ms != 0 && !look.at_rest_now() && ago != REST {
                    Spin::Turning(Some(look.clock_ms))
                } else {
                    Spin::Turning(None)
                };
                spinner::draw_ring(
                    surface,
                    (now.x + now.w / 2) as f32,
                    (now.y + now.h / 2) as f32,
                    size,
                    spin,
                );
            }
            None if disabled => button_off(surface, now, "今すぐ"),
            None => {
                if let Some(c) = control_of(at, Kind::Now) {
                    button(surface, now, look, c, "今すぐ", ButtonLevel::Normal);
                }
            }
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(NOW_MS + kit::MARK_MS + MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done => look.within(kit::MARK_MS.max(SHOW_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let (list, n) = controls_of(th, r, look);
    for (rect, _, _) in &list[..n] {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = super::super::default_try_look(tried, now_ms);
    let th = ShellThemeV1::MIDNIGHT;
    let (list, n) = controls_of(
        &th,
        ShellRect {
            x: 0,
            y: 0,
            w: 1_000,
            h: 1_000,
        },
        &look,
    );
    let (_, at, kind) = *list[..n].get(usize::from(control))?;
    // Only the change just made is fresh: `was` keeps the value before it.
    let value = match kind {
        Kind::Switch => tried.value ^ (1 << at),
        Kind::Now => tried.value | (1 << (at + 4)),
    };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "scheduled-runs",
    group: ShellPartGroupV1::Runs,
    name: "予定の実行",
    role: "夜間に決まった時刻で動く作業の一覧。入・切のつまみで予定を止め、今すぐ実行もできる。行には次の時刻と前回の結果が出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 2_000,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
