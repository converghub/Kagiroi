//! agent-activity-log（作業の記録）: what was done, in time order, newest
//! on top, one line of the record a line: when (the guest's clock), to
//! what, what happened and how. An entry that comes in rises into the top
//! and the others move down a line. Picking what it was done to shows those
//! entries alone; the rows make way one after another.
//!
//! The sample is the live-swap supervisor's record taken on a guest
//! (`kagiroi.live_swap.record.v1`): a caller hands the lines on as they are.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{
    Decided, LIVE_SWAP, SwapRecord, coming, dot, still_coming, text_fit, touch, uptime,
};

/// The filters: everything, then what it was done to.
const FILTERS: [(&str, Option<&str>); 4] = [
    ("すべて", None),
    ("パネル", Some("live-swap-panel")),
    ("監督", Some("監督")),
    ("数える", Some("live-swap-counter")),
];
/// Rows shown at once.
const ROWS: usize = 6;

/// What it was done to, short, and its dot's color.
fn subject(th: &ShellThemeV1, line: &SwapRecord<'_>) -> (&'static str, Rgb) {
    match line.service {
        Some("live-swap-panel") => ("パネル", th.brand_low),
        Some("live-swap-counter") => ("数える", th.brand),
        // The supervisor itself, and the packages of it.
        _ => ("監督", th.ok),
    }
}

/// True when `line` passes the filter `at`.
fn passes(at: usize, line: &SwapRecord<'_>) -> bool {
    match FILTERS[at.min(FILTERS.len() - 1)].1 {
        None => true,
        Some("監督") => line.service.is_none_or(|s| s == "kagiroi-live-swap"),
        Some(service) => line.service == Some(service),
    }
}

/// How the changes of the sample's lines were decided: the package
/// service's verdict a caller joins to the line by `seq`. The record does
/// not carry it yet; these are sample verdicts (every swap of the sample
/// lay inside the range that goes ahead by itself).
const VERDICTS: [(u32, Decided); 4] = [
    (11, Decided::Auto),
    (15, Decided::RolledBack),
    (20, Decided::Auto),
    (22, Decided::RolledBack),
];

fn decided_of(seq: u32) -> Option<Decided> {
    VERDICTS.iter().find(|(s, _)| *s == seq).map(|(_, d)| *d)
}

/// What the line says after its verb: the versions, and how it went.
pub(in super::super) fn summary(line: &SwapRecord<'_>) -> ShellText {
    let (from, to) = (line.from.unwrap_or(""), line.to.unwrap_or(""));
    match line.event {
        "installed" => format::text(format_args!(
            "{to} · {}",
            line.sha256.map_or("", |h| &h[..8.min(h.len())])
        )),
        "swap_requested" => match line.reason {
            Some(reason) => format::text(format_args!("→ {to} · {reason}")),
            None => format::text(format_args!("→ {to}")),
        },
        "applied" => format::text(format_args!(
            "{from} → {to} · 止まった {} ms",
            line.timing("boundary_to_first_checkpoint").unwrap_or(0)
        )),
        "supervisor_applied" => format::text(format_args!(
            "{from} → {to} · {} ms",
            line.timing("exec_to_healthy").unwrap_or(0)
        )),
        "started" => format::text(format_args!("{to} · {}", line.reason.unwrap_or(""))),
        _ if !from.is_empty() => match (line.reason, line.generation, line.step) {
            (Some(reason), _, _) => format::text(format_args!("{from} → {to} · {reason}")),
            (None, Some(g), Some(step)) => {
                format::text(format_args!("{from} → {to} · 世代 {g} 手順 {step}"))
            }
            _ => format::text(format_args!("{from} → {to}")),
        },
        _ => format::plain(to),
    }
}

/// The lines the part shows in `look`, newest first; the one coming in, if
/// any, is the first.
fn entries(look: &PartLook) -> ([Option<&'static SwapRecord<'static>>; ROWS], bool) {
    let filter = if look.trying {
        usize::from(look.value)
    } else {
        0
    };
    // The newest line and the lines before it, by `seq`.
    let (newest, coming_in) = match look.state {
        _ if look.trying => (20, true),
        ShellPartStateV1::Running => (14, true),
        ShellPartStateV1::Failed => (15, true),
        _ => (11, false),
    };
    let arriving = coming_in
        && !look.at_rest_now()
        && look.clock_ms != 0
        && (look.trying
            || matches!(
                look.state,
                ShellPartStateV1::Running | ShellPartStateV1::Failed
            ));
    let mut out = [None; ROWS];
    let mut n = 0;
    for line in LIVE_SWAP.iter().rev() {
        if n == ROWS {
            break;
        }
        if line.seq <= newest && passes(filter, line) {
            out[n] = Some(line);
            n += 1;
        }
    }
    let fresh = arriving && out[0].is_some_and(|line| line.seq == newest);
    (out, fresh)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 440),
        scaled(th, 70) + row_h(th) * ROWS as i32 + scaled(th, 6),
    )
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 23)
}

fn chips(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 4] {
    let pad = scaled(th, 12);
    let y = r.y + pad + scaled(th, 24);
    let h = scaled(th, 22);
    let style = th.text(11, [0; 3]);
    let mut x = r.x + pad;
    core::array::from_fn(|at| {
        let w = paint::measure(FILTERS[at].0, style) + scaled(th, 18);
        let out = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
        out
    })
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let head_cy = r.y + pad + scaled(&th, 5);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "作業の記録",
        r.w / 2,
    );
    let _ = paint::text_right(
        surface,
        r.right() - pad,
        th.text_top(head_cy, 11),
        th.text(11, if disabled { th.attention } else { th.ink_faint }),
        if disabled {
            "監督の記録を読めません"
        } else {
            "入れ替えの監督の記録 · session 408826fc"
        },
        r.w / 2,
    );
    let chosen = if look.trying {
        usize::from(look.value)
    } else {
        0
    };
    for (at, chip) in chips(&th, r).iter().enumerate() {
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, at as u8)
        };
        let on = at == chosen;
        paint::fill_round_rect(
            surface,
            *chip,
            chip.h / 2,
            if on && !disabled { look.live } else { th.line },
            if on {
                40
            } else {
                (8.0 + 14.0 * lit + if held { 12.0 } else { 0.0 }) as u8
            },
        );
        if on {
            paint::stroke_round_rect(
                surface,
                *chip,
                chip.h / 2,
                if disabled { th.ink_dim } else { look.live },
                200,
            );
        }
        let cy = chip.y + chip.h / 2;
        let _ = paint::text(
            surface,
            chip.x + scaled(&th, 9),
            th.text_top(cy, 11),
            th.text(
                11,
                if disabled {
                    th.ink_dim
                } else if on || lit > 0.0 {
                    th.ink
                } else {
                    th.ink_soft
                },
            ),
            FILTERS[at].0,
            chip.w,
        );
    }
    // The entries.
    let (list, arriving) = entries(look);
    let rh = row_h(&th);
    let top = r.y + pad + scaled(&th, 56);
    let switched = look.trying && look.value_since_ms != REST && look.clock_ms != 0;
    // While the newest comes in, the others move down from a line higher.
    let push = if arriving && !switched {
        1.0 - ease_out(super::super::motion::progress(look.since_ms, MOVE_MS))
    } else {
        0.0
    };
    let time_style = kit::digits(th.text(11, if disabled { th.ink_dim } else { th.ink_faint }));
    let time_w = paint::measure("0:00.0", time_style);
    for (row, line) in list.iter().enumerate() {
        let Some(line) = line else {
            continue;
        };
        let fresh = row == 0 && arriving;
        let (dy, strength) = if switched {
            coming(&th, look, look.value_since_ms, row)
        } else if fresh {
            // It comes once the others have made room.
            coming(&th, look, look.since_ms.saturating_sub(MOVE_MS / 2), 0)
        } else if arriving {
            (-libm::roundf(rh as f32 * push) as i32, 1.0)
        } else {
            (0, 1.0)
        };
        let y = top + row as i32 * rh + dy;
        let cy = y + rh / 2;
        let fade = |c| kit::faded(look.ground, c, strength);
        if fresh {
            // The entry that came in is washed a moment.
            let wash = (1.0 - look.out(MOVE_MS, MOVE_MS * 4)) * strength;
            if wash > 0.0 {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: r.x + pad / 2,
                        y,
                        w: r.w - pad,
                        h: rh,
                    },
                    scaled(&th, 5),
                    look.live,
                    (26.0 * wash) as u8,
                );
            }
        }
        // When, by the guest's clock.
        let at = uptime(line.monotonic_ms);
        let _ = paint::text_right(
            surface,
            r.x + pad + time_w,
            th.text_top(cy, 11),
            kit::digits(th.text(11, fade(time_style.color))),
            at.as_str(),
            time_w + 1,
        );
        // To what.
        let (what, color) = subject(&th, line);
        let who_x = r.x + pad + time_w + scaled(&th, 12);
        dot(
            surface,
            who_x as f32 + 3.0,
            cy as f32,
            3.0,
            if disabled { th.ink_dim } else { color },
            strength,
        );
        let who_w = scaled(&th, 52);
        let _ = text_fit(
            surface,
            who_x + scaled(&th, 10),
            th.text_top(cy, 11),
            th.text(11, fade(if disabled { th.ink_dim } else { th.ink_faint })),
            what,
            who_w - scaled(&th, 10),
        );
        // What happened, and how.
        let wrong = line.went_wrong();
        let verb_x = who_x + who_w;
        let verb_style = th
            .text(
                12,
                fade(if disabled {
                    th.ink_dim
                } else if wrong {
                    th.attention
                } else {
                    th.ink
                }),
            )
            .semibold();
        let verb_w = paint::text(
            surface,
            verb_x,
            th.text_top(cy, 12),
            verb_style,
            line.verb(),
            scaled(&th, 80),
        );
        let what_x = verb_x + verb_w + scaled(&th, 8);
        // How it was decided, as the verdict handed on with the line says.
        let decided_w = decided_of(line.seq).map_or(0, |d| {
            let color = match d {
                Decided::Auto => th.ok,
                Decided::Waiting | Decided::Outside => th.attention,
                _ => th.ink_soft,
            };
            paint::text_right(
                surface,
                r.right() - pad,
                th.text_top(cy, 11),
                th.text(11, fade(if disabled { th.ink_dim } else { color })),
                d.words(),
                scaled(&th, 90),
            ) + scaled(&th, 8)
        });
        let said = summary(line);
        let _ = text_fit(
            surface,
            what_x,
            th.text_top(cy, 11),
            kit::digits(th.text(11, fade(if disabled { th.ink_dim } else { th.ink_soft }))),
            said.as_str(),
            r.right() - pad - decided_w - what_x,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.within(MOVE_MS * 5)
            || (look.value_since_ms != REST && still_coming(ROWS, look.value_since_ms));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Failed => look.within(MOVE_MS * 5),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = ShellPartStateV1::Running;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    for chip in chips(th, r) {
        out.push(chip);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= FILTERS.len() || u16::from(control) == tried.value {
        return None;
    }
    Some(tried.valued(u16::from(control), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-activity-log",
    group: ShellPartGroupV1::Runs,
    name: "作業の記録",
    role: "したことを記録の 1 行ずつ時系列で並べ、入れ替えには自動で入れた・自動で戻したなどの判定を添える（見本は入れ替えの監督の記録 kagiroi.live_swap.record.v1）。新しい記録は上に入る。何にしたことかで絞れる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
