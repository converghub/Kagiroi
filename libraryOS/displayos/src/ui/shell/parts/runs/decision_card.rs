//! decision-card（判断のカード）: a choice an agent made — what was to be
//! decided, the way it chose and the ways it did not, each with its reason
//! — and the person's answer. A band marks the way chosen; the person can
//! choose another, and the band goes there on a spring, carrying on from
//! where it is if chosen again on its way. Going on with it turns a ring
//! until the record says it is under way; the tag lands its mark.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::{self, Tag};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, REST, SPRING, ShellPartGroupV1, ShellPartStateV1,
    ShellPartStatusV1, ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{button, button_off, swap_words, text_fit, touch};

/// One way to go, and why it was or was not taken.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Way<'a> {
    pub what: &'a str,
    pub why: &'a str,
    /// The package service's verdict on it: `None` inside the range that
    /// goes ahead by itself, else why it is outside.
    pub outside: Option<&'a str>,
}

const QUESTION: &str = "accept4 の空回りをどう直すか";
const WAYS: [Way<'static>; 3] = [
    Way {
        what: "接続が来るまで待つ形にする",
        why: "CPU 0.9 → 0.01 コア · 変更は displayos の 1 ファイル",
        outside: None,
    },
    Way {
        what: "待つ間隔を 10 ms にする",
        why: "変更は小さいが、接続の遅れが 10 ms 増える",
        outside: None,
    },
    Way {
        what: "カーネルで accept4 を待たせる",
        why: "変更は小さいが、カーネルの中の Linux の実装が増える",
        outside: Some("カーネルの変更"),
    },
];

/// How long going on with it takes in the sample to try.
const WORK_MS: u64 = 1_200;
const ROW_PX: f32 = 40.0;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 430), scaled(th, 204))
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 40)
}

fn top(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + scaled(th, 40)
}

fn go_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let pad = scaled(th, 12);
    let h = scaled(th, 26);
    ShellRect {
        x: r.x + pad,
        y: r.bottom() - pad - h,
        w: widgets::button_width(th, "この案で進める"),
        h,
    }
}

/// Where the band stands, in rows, and the way chosen.
fn band(look: &PartLook) -> (f32, usize) {
    if look.trying {
        // Where it goes once it stays within a pixel of it: its last swings
        // would only flip a pixel there and back (`kit::spring_settled`).
        let (at, _) = look.spring_settled(ROW_PX);
        return (at, usize::from(look.value).min(WAYS.len() - 1));
    }
    (0.0, 0)
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1, chosen: usize) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("進めている", th.brand_low, None),
        ShellPartStateV1::Done => t("記録した", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("不合格", th.attention, Some(kit::Mark::Cross)),
        ShellPartStateV1::Disabled => t("決めた後", th.ink_faint, None),
        _ if chosen != 0 => t("本人が選び直した", th.ink_soft, None),
        _ => t("Claude が選んだ", th.ink_soft, None),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let (at, chosen) = band(look);
    widgets::card(surface, r);
    // The head: what was to be decided, and the tag.
    let head_cy = r.y + pad + scaled(&th, 8);
    let now = tag(&th, look.state, chosen);
    let was_chosen = if look.trying {
        usize::from(look.was)
    } else {
        chosen
    };
    let before = look
        .from
        .map(|from| tag(&th, from, was_chosen))
        .or_else(|| {
            (look.trying && look.value != look.was).then(|| tag(&th, look.state, was_chosen))
        });
    let tag_t =
        if look.trying && look.value_since_ms != REST && look.state == ShellPartStateV1::Idle {
            look.value_out(MOVE_MS)
        } else {
            look.out(0, MOVE_MS)
        };
    let tag_w = badge::width(&th, &now);
    let label = th.text(11, th.ink_faint);
    let label_w = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 11),
        label,
        "決めること",
        scaled(&th, 70),
    );
    let _ = text_fit(
        surface,
        r.x + pad + label_w + scaled(&th, 8),
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        QUESTION,
        r.w - pad * 3 - tag_w - label_w - scaled(&th, 8),
    );
    badge::draw_tag(
        surface,
        r.right() - pad,
        head_cy,
        &now,
        before.as_ref().filter(|b| b.words != now.words),
        tag_t,
        kit::mark_drawn(look),
        th.card,
    );
    // The band under the way chosen, at its place to a part of a pixel.
    let rh = row_h(&th);
    let rows_top = top(&th, r);
    if !disabled {
        kit::inside(
            surface,
            ShellRect {
                x: r.x + pad / 2,
                y: rows_top,
                w: r.w - pad,
                h: rh * WAYS.len() as i32,
            },
            |surface, area| {
                // The band at its place to a part of a pixel: the rows its
                // edges cross are as strong as it covers them, so that it
                // glides and settles without stepping a pixel back and forth.
                let top = area.y as f32 + at * rh as f32;
                let bottom = top + (rh - 2) as f32;
                let (first, last) = (libm::ceilf(top) as i32, libm::floorf(bottom) as i32);
                let band = ShellRect {
                    x: area.x,
                    y: first,
                    w: area.w,
                    h: last - first,
                };
                let radius = scaled(&th, 6);
                paint::fill_round_rect(surface, band, radius, look.live, 26);
                for (y, cover) in [
                    (first - 1, first as f32 - top),
                    (last, bottom - last as f32),
                ] {
                    if cover > 0.0 {
                        paint::blend_rect(
                            surface,
                            ShellRect {
                                x: area.x + radius,
                                y,
                                w: area.w - radius * 2,
                                h: 1,
                            },
                            look.live,
                            (26.0 * cover) as u8,
                        );
                    }
                }
                paint::fill_rect(
                    surface,
                    ShellRect {
                        x: band.x,
                        y: band.y + 4,
                        w: 2,
                        h: band.h - 8,
                    },
                    look.live,
                );
            },
        );
    }
    for (row, way) in WAYS.iter().enumerate() {
        let y = rows_top + row as i32 * rh;
        let is = row == chosen;
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, row as u8 + 1)
        };
        if lit > 0.0 && !is {
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: r.x + pad / 2,
                    y,
                    w: r.w - pad,
                    h: rh - 2,
                },
                scaled(&th, 6),
                th.line,
                (12.0 * lit + if held { 10.0 } else { 0.0 }) as u8,
            );
        }
        // A round mark, full for the way chosen.
        let cx = (r.x + pad + scaled(&th, 8)) as f32;
        let cy = (y + scaled(&th, 13)) as f32;
        paint::ring(
            surface,
            cx,
            cy,
            5.0,
            1.3,
            if is && !disabled {
                look.live
            } else {
                th.ink_faint
            },
            255,
        );
        if is {
            paint::fill_circle(
                surface,
                cx,
                cy,
                2.6,
                if disabled { th.ink_dim } else { look.live },
                255,
            );
        }
        let x = r.x + pad + scaled(&th, 22);
        let what = th.text(
            12,
            if disabled {
                th.ink_dim
            } else if is {
                th.ink
            } else {
                th.ink_soft
            },
        );
        let what = if is { what.semibold() } else { what };
        // Whether it lies inside the range, as the verdict says.
        let range_words = if way.outside.is_some() {
            "範囲の外"
        } else {
            "範囲内"
        };
        let range_style = th.text(
            11,
            match (disabled, way.outside.is_some()) {
                (true, _) => th.ink_dim,
                (_, true) => th.attention,
                _ => th.ink_faint,
            },
        );
        let range_w = paint::text_right(
            surface,
            r.right() - pad,
            y + scaled(&th, 5),
            range_style,
            range_words,
            scaled(&th, 70),
        );
        let _ = text_fit(
            surface,
            x,
            y + scaled(&th, 4),
            what,
            way.what,
            r.right() - pad - range_w - scaled(&th, 10) - x,
        );
        let _ = text_fit(
            surface,
            x,
            y + scaled(&th, 21),
            th.text(11, if disabled { th.ink_dim } else { th.ink_faint }),
            way.why,
            r.right() - pad - x,
        );
    }
    // Going on with it.
    let go = go_rect(&th, r);
    let note_x = go.right() + scaled(&th, 12);
    let note_cy = go.y + go.h / 2;
    match look.state {
        ShellPartStateV1::Running => {
            let icon = scaled(&th, 13) as f32;
            let turning = look.clock_ms != 0 && !look.at_rest_now();
            spinner::draw_ring(
                surface,
                go.x as f32 + icon / 2.0,
                note_cy as f32,
                icon,
                Spin::Turning(turning.then_some(look.clock_ms)),
            );
            let _ = paint::text(
                surface,
                go.x + scaled(&th, 20),
                th.text_top(note_cy, 11),
                th.text(11, th.ink_soft),
                "Claude がこの案で直しています",
                r.right() - pad - go.x,
            );
        }
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            let words = if look.state == ShellPartStateV1::Done {
                "記録した · 04:05 · 選んだ理由も残っています"
            } else {
                "複製した VM で不合格 · 別の案を選べます"
            };
            let t = look.out(0, SHOW_MS);
            let mut x = go.x;
            if look.trying {
                let again = ShellRect {
                    w: widgets::button_width(&th, "最初から"),
                    ..go
                };
                button(surface, again, look, 0, "最初から", ButtonLevel::Normal);
                x = again.right() + scaled(&th, 12);
            }
            let _ = paint::text(
                surface,
                x,
                th.text_top(note_cy, 11),
                th.text(
                    11,
                    kit::faded(
                        th.card,
                        if look.state == ShellPartStateV1::Failed {
                            th.attention
                        } else {
                            th.ink_soft
                        },
                        t,
                    ),
                ),
                words,
                r.right() - pad - x,
            );
        }
        _ => {
            if disabled {
                button_off(surface, go, "この案で進める");
            } else {
                button(surface, go, look, 0, "この案で進める", ButtonLevel::Primary);
            }
            let note_of = |way: u16| match (way, WAYS[usize::from(way).min(WAYS.len() - 1)].outside)
            {
                (_, Some(_)) => "範囲の外（カーネルの変更）· 確認して進める",
                (0, None) => "Claude が選んだ · 範囲内（確認なしで進む）",
                _ => "本人が選び直した · 範囲内",
            };
            let note = note_of(chosen as u16);
            let was_note = (look.trying && look.value != look.was).then(|| note_of(look.was));
            swap_words(
                surface,
                ShellRect {
                    x: note_x,
                    y: note_cy - scaled(&th, 9),
                    w: r.right() - pad - note_x,
                    h: scaled(&th, 18),
                },
                note_x,
                th.text_top(note_cy, 11),
                was_note,
                if disabled {
                    "もう決まっています"
                } else {
                    note
                },
                th.text(11, if disabled { th.ink_dim } else { th.ink_faint }),
                if look.trying {
                    look.value_out(MOVE_MS)
                } else {
                    1.0
                },
                th.card,
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    let springing = look.trying && look.clock_ms < kit::spring_rest_ms(&look.spring, ROW_PX);
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => true,
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            springing || look.within(kit::MARK_MS.max(MOVE_MS).max(SHOW_MS))
        }
        _ => springing || (look.trying && (look.value_within(MOVE_MS) || look.within(MOVE_MS))),
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
            look.from = None;
        } else if look.since_ms >= WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if matches!(
        look.state,
        ShellPartStateV1::Disabled | ShellPartStateV1::Running
    ) {
        return out;
    }
    let pad = scaled(th, 12);
    let rh = row_h(th);
    let rows_top = top(th, r);
    // Going on first: it is what the card is for.
    if matches!(
        look.state,
        ShellPartStateV1::Done | ShellPartStateV1::Failed
    ) {
        out.push(ShellRect {
            w: widgets::button_width(th, "最初から"),
            ..go_rect(th, r)
        });
        return out;
    }
    out.push(go_rect(th, r));
    for row in 0..WAYS.len() as i32 {
        out.push(ShellRect {
            x: r.x + pad / 2,
            y: rows_top + row * rh,
            w: r.w - pad,
            h: rh - 2,
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match (look.state, control) {
        (ShellPartStateV1::Running, _) => None,
        (ShellPartStateV1::Done | ShellPartStateV1::Failed, 0) => Some(ShellPartsTryV1 {
            from: Some(look.state),
            ..ShellPartsTryV1::start(tried.part, now_ms)
        }),
        (_, 0) => Some(ShellPartsTryV1 {
            from: Some(look.state),
            ..tried.going(ShellPartStateV1::Running, now_ms)
        }),
        (ShellPartStateV1::Done | ShellPartStateV1::Failed, _) => None,
        (_, control) if usize::from(control) <= WAYS.len() => {
            let row = control - 1;
            let spring = tried.spring().retarget(SPRING, f32::from(row), now_ms);
            Some(
                ShellPartsTryV1 {
                    state: ShellPartStateV1::Idle,
                    from: None,
                    ..*tried
                }
                .valued(u16::from(row), now_ms)
                .with_spring(spring),
            )
        }
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "decision-card",
    group: ShellPartGroupV1::Runs,
    name: "判断のカード",
    role: "エージェントが選んだ案と選ばなかった案を、それぞれの理由と、自動で進める範囲の内か外かとともに見せる。本人が別の案を選ぶと帯がばねで移り、この案で進めると記録に残る",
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
    try_look,
    controls,
    press,
};
