//! approval-gates（承認の関門）: the gates a new version passes before it
//! is swapped into the running system: the six conditions of the range that
//! goes ahead by itself (outside the kernel, no wider permissions, signature
//! and hash, the host's checks and the cloned VM's comparison, a way back,
//! a record), as the package service's verdict says each went, then the
//! trial under the swap supervisor and its record. Which gates it passed
//! and where it stopped show at a glance: a gate passed draws its mark, the
//! line to the next one fills, the gate at work turns its ring only while
//! the record says it works. Stopped outside the range, the change waits
//! for the person's answer.

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::{self, Tag};
use super::super::base::spinner::{self, Spin};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{Decided, RANGE, button, button_off, swap_line, swap_words, text_fit};

/// How a gate stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Gate {
    /// Passed.
    Passed,
    /// Waits for the person's answer.
    Asks,
    /// At work: its ring turns.
    Working,
    /// Did not pass.
    Failed,
    /// The person left the change here.
    Left,
    /// Not reached yet.
    Ahead,
}

/// One gate: its name and what its record says.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct GateLine<'a> {
    pub name: &'a str,
    pub said: ShellText,
    pub how: Gate,
}

/// How long the swap of the sample to try takes.
const SWAP_WORK_MS: u64 = 1_500;

/// Which way the sample went: the person left the change out of range, or
/// let it through.
const LEFT: u16 = 1;
const LET_THROUGH: u16 = 2;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 460), scaled(th, 150))
}

/// The gates of the sample in `state`, going `value`'s way: the six
/// conditions of the range that goes ahead by itself, as the package
/// service's verdict says each went (an example verdict: the record has no
/// verdict yet), with what the live-swap supervisor's record says of the
/// swap — the panel from 1.0.0 to 2.0.0 (`seq` 4, 8 to 11), the broken
/// 3.0.0 taken back after its trial (`seq` 5, 12 to 15).
fn gates(state: ShellPartStateV1, value: u16) -> [GateLine<'static>; 6] {
    let g = |at: usize, said: ShellText, how| GateLine {
        name: RANGE[at].0,
        said,
        how,
    };
    let p = format::plain;
    let signed = |seq: u32| {
        let sha = swap_line(seq).sha256.unwrap_or("");
        format::plain(&sha[..8.min(sha.len())])
    };
    let failed = state == ShellPartStateV1::Failed && value != LEFT;
    let first = [
        g(0, p("live-swap"), Gate::Passed),
        match (value, state) {
            (LEFT, _) => g(1, p("断った"), Gate::Left),
            (LET_THROUGH, _) => g(1, p("本人が許可"), Gate::Passed),
            (_, ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed) => {
                g(1, p("同じ"), Gate::Passed)
            }
            // The verdict: one more host to connect to.
            _ => g(1, p("接続先 +1"), Gate::Failed),
        },
        g(2, signed(if failed { 5 } else { 4 }), Gate::Passed),
        g(3, p("合格"), Gate::Passed),
    ];
    let [a, b, c, d] = first;
    let (trial, record) = match state {
        _ if value == LEFT => (
            g(4, p("—"), Gate::Ahead),
            g(5, p("断った記録"), Gate::Passed),
        ),
        ShellPartStateV1::Running => {
            let started = swap_line(10);
            (
                g(
                    4,
                    format::text(format_args!(
                        "試用 · 世代 {}",
                        started.generation.unwrap_or(0)
                    )),
                    Gate::Working,
                ),
                g(5, p("—"), Gate::Ahead),
            )
        }
        ShellPartStateV1::Done => (
            g(
                4,
                format::text(format_args!(
                    "正常 {} ms",
                    swap_line(11).timing("boundary_to_healthy").unwrap_or(0)
                )),
                Gate::Passed,
            ),
            g(5, p("seq 11"), Gate::Passed),
        ),
        ShellPartStateV1::Failed => (
            g(4, p("応答なし"), Gate::Failed),
            g(5, p("seq 15"), Gate::Passed),
        ),
        _ => (g(4, p("試用の前"), Gate::Ahead), g(5, p("—"), Gate::Ahead)),
    };
    [a, b, c, d, trial, record]
}

/// What the gates are for: the service and its versions, from the record.
fn title_of(state: ShellPartStateV1, value: u16) -> ShellText {
    let line = if state == ShellPartStateV1::Failed && value != LEFT {
        swap_line(15)
    } else {
        swap_line(11)
    };
    format::text(format_args!(
        "{} {} → {}",
        line.subject(),
        line.from.unwrap_or(""),
        line.to.unwrap_or("")
    ))
}

/// The tag of the change.
fn tag(th: &ShellThemeV1, state: ShellPartStateV1, value: u16) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    if value == LEFT {
        return Decided::Refused.tag(th);
    }
    match state {
        ShellPartStateV1::Running if value == LET_THROUGH => t("入れ替え中", th.brand_low, None),
        ShellPartStateV1::Running => t("自動で入れている", th.brand_low, None),
        ShellPartStateV1::Done if value == LET_THROUGH => {
            t("入れた", th.ok, Some(kit::Mark::Check))
        }
        ShellPartStateV1::Done => Decided::Auto.tag(th),
        ShellPartStateV1::Failed => Decided::RolledBack.tag(th),
        ShellPartStateV1::Disabled => t("確認待ち", th.ink_faint, None),
        _ => Decided::Outside.tag(th),
    }
}

/// The line under the gates.
fn note(state: ShellPartStateV1, value: u16) -> &'static str {
    if value == LEFT {
        return "断りました。今の版 1.0.0 のままです";
    }
    match state {
        ShellPartStateV1::Running if value == LET_THROUGH => {
            "本人が通しました。試用で正常を待っています"
        }
        ShellPartStateV1::Running => "範囲内なので、確認なしで入れています",
        ShellPartStateV1::Done if value == LET_THROUGH => {
            "正常の確認まで 705 ms · 1.0.0 に戻せます"
        }
        ShellPartStateV1::Done => "6 つの条件を満たし自動で入れた · 戻せます",
        ShellPartStateV1::Failed => "no_health_within_20.0s · 20272 ms で 2.0.0 に戻した",
        ShellPartStateV1::Disabled => "ほかの入れ替えが終わるまで通せません",
        _ => "範囲の外: 接続先が 1 つ増える（権限を広げる）",
    }
}

/// The answers the sample offers.
fn answers(
    state: ShellPartStateV1,
    value: u16,
    trying: bool,
) -> &'static [(&'static str, ButtonLevel)] {
    if value == LEFT {
        return &[("最初から", ButtonLevel::Normal)];
    }
    match state {
        ShellPartStateV1::Running => &[],
        ShellPartStateV1::Done | ShellPartStateV1::Failed if trying => {
            &[("最初から", ButtonLevel::Normal)]
        }
        // What went in by itself can be taken back.
        ShellPartStateV1::Done => &[("戻す", ButtonLevel::Normal)],
        ShellPartStateV1::Failed => &[("記録を見る", ButtonLevel::Quiet)],
        _ => &[
            ("通す", ButtonLevel::Primary),
            ("見送る", ButtonLevel::Normal),
        ],
    }
}

fn answer_rects(th: &ShellThemeV1, r: ShellRect, list: &[(&str, ButtonLevel)]) -> [ShellRect; 2] {
    let pad = scaled(th, 12);
    let h = scaled(th, 26);
    let y = r.bottom() - pad - h;
    let mut out = [ShellRect::EMPTY; 2];
    let mut x = r.x + pad;
    for (at, (words, _)) in list.iter().enumerate().take(2) {
        let w = widgets::button_width(th, words).max(scaled(th, 64));
        out[at] = ShellRect { x, y, w, h };
        x += w + scaled(th, 6);
    }
    out
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let value = look.value;
    let disabled = state == ShellPartStateV1::Disabled;
    widgets::card(surface, r);
    let pad = scaled(&th, 12);
    // The head: what the change is, and its tag.
    let head_cy = r.y + pad + scaled(&th, 8);
    let now = tag(&th, state, value);
    let before = look.from.map(|from| tag(&th, from, look.was));
    let tag_w = badge::width(&th, &now);
    let title = th
        .text(13, if disabled { th.ink_soft } else { th.ink })
        .semibold();
    let _ = text_fit(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        title,
        title_of(state, value).as_str(),
        r.w - pad * 3 - tag_w,
    );
    badge::draw_tag(
        surface,
        r.right() - pad,
        head_cy,
        &now,
        before.as_ref().filter(|b| b.words != now.words),
        look.out(0, MOVE_MS),
        kit::mark_drawn(look),
        th.card,
    );
    // The gates.
    let lines = gates(state, value);
    let was = look.from.map(|from| gates(from, look.was));
    let row = ShellRect {
        x: r.x + pad,
        y: r.y + pad + scaled(&th, 28),
        w: r.w - pad * 2,
        h: scaled(&th, 52),
    };
    draw_gates(surface, row, look, &lines, was.as_ref());
    // The line under them, and the answers.
    let list = answers(state, value, look.trying);
    let rects = answer_rects(&th, r, list);
    let mut x = r.x + pad;
    for (at, (words, level)) in list.iter().enumerate().take(2) {
        if disabled {
            button_off(surface, rects[at], words);
        } else {
            button(surface, rects[at], look, at as u8, words, *level);
        }
        x = rects[at].right() + scaled(&th, 12);
    }
    let note_style = th.text(11, if disabled { th.ink_dim } else { th.ink_faint });
    let note_cy = if list.is_empty() {
        r.bottom() - pad - scaled(&th, 13)
    } else {
        rects[0].y + rects[0].h / 2
    };
    let old = look
        .from
        .map(|from| note(from, look.was))
        .filter(|_| look.moves());
    let clip = ShellRect {
        x,
        y: note_cy - scaled(&th, 10),
        w: r.right() - pad - x,
        h: scaled(&th, 20),
    };
    let words = note(state, value);
    if paint::measure(words, note_style) <= clip.w || old.is_some() {
        swap_words(
            surface,
            clip,
            x,
            th.text_top(note_cy, 11),
            old,
            words,
            note_style,
            look.out(0, MOVE_MS),
            th.card,
        );
    } else {
        let _ = text_fit(
            surface,
            x,
            th.text_top(note_cy, 11),
            note_style,
            words,
            clip.w,
        );
    }
}

/// The gates along `row`: a node each, joined by lines, with the gate's
/// name and its record under it. `was` is how they stood before.
pub(in super::super) fn draw_gates(
    surface: &mut Surface<'_>,
    row: ShellRect,
    look: &PartLook,
    lines: &[GateLine<'_>],
    was: Option<&[GateLine<'_>; 6]>,
) {
    let th = surface.th;
    let n = lines.len().max(1) as i32;
    let col = row.w / n;
    let radius = scaled(&th, 9) as f32;
    let cy = row.y as f32 + radius + 1.0;
    let disabled = look.state == ShellPartStateV1::Disabled;
    let changed = |at: usize| {
        was.and_then(|w| w.get(at))
            .is_some_and(|before| before.how != lines[at].how)
    };
    // The lines between the nodes: a track, and over it what was passed,
    // filling from the left when the gate before it was just passed.
    for at in 0..lines.len().saturating_sub(1) {
        let x0 = row.x as f32 + col as f32 * (at as f32 + 0.5) + radius + 4.0;
        let x1 = row.x as f32 + col as f32 * (at as f32 + 1.5) - radius - 4.0;
        paint::line(
            surface,
            (x0, cy),
            (x1, cy),
            1.5,
            th.line,
            th.line_alpha.max(40),
        );
        if lines[at].how == Gate::Passed && !disabled {
            let t = if changed(at) {
                look.out(SHOW_MS / 2, SHOW_MS)
            } else {
                1.0
            };
            if t > 0.0 {
                paint::line(
                    surface,
                    (x0, cy),
                    (x0 + (x1 - x0) * t, cy),
                    2.0,
                    kit::faded(look.ground, th.ok, 0.8),
                    255,
                );
            }
        }
    }
    for (at, gate) in lines.iter().enumerate() {
        let cx = row.x as f32 + col as f32 * (at as f32 + 0.5);
        draw_node(
            surface,
            cx,
            cy,
            radius,
            at,
            gate.how,
            look,
            changed(at),
            disabled,
        );
        // The name and the record, centered under the node.
        let name_style = th.text(
            12,
            match (disabled, gate.how) {
                (true, _) => th.ink_dim,
                (_, Gate::Ahead) => th.ink_faint,
                _ => th.ink,
            },
        );
        let name_y = (cy + radius) as i32 + scaled(&th, 6);
        let room = col - scaled(&th, 6);
        let name_w = paint::measure(gate.name, name_style).min(room);
        let _ = text_fit(
            surface,
            cx as i32 - name_w / 2,
            name_y,
            name_style,
            gate.name,
            room,
        );
        let said_style = th.text(
            11,
            match gate.how {
                Gate::Failed => th.attention,
                _ if disabled => th.ink_dim,
                Gate::Ahead => th.ink_dim,
                _ => th.ink_faint,
            },
        );
        let said_y = name_y + kit::line_h(name_style);
        let said = gate.said.as_str();
        let said_w = paint::measure(said, said_style).min(room);
        let old = was
            .and_then(|w| w.get(at))
            .map(|before| before.said.as_str())
            .filter(|_| look.moves());
        let clip = ShellRect {
            x: cx as i32 - col / 2,
            y: said_y,
            w: col,
            h: kit::line_h(said_style),
        };
        match old.filter(|o| *o != said) {
            Some(old_words) => {
                // The old words make way from where they stood.
                let old_w = paint::measure(old_words, said_style).min(room);
                let t = look.out(0, MOVE_MS);
                let place = super::super::motion::swap::swap(t, scaled(&th, 8) as f32);
                let _ = kit::text_in(
                    surface,
                    clip,
                    cx as i32 - old_w / 2,
                    said_y + libm::roundf(place.old_dy) as i32,
                    th.text(
                        11,
                        kit::faded(look.ground, said_style.color, place.old_strength),
                    ),
                    old_words,
                );
                let _ = kit::text_in(
                    surface,
                    clip,
                    cx as i32 - said_w / 2,
                    said_y + libm::roundf(place.new_dy) as i32,
                    th.text(
                        11,
                        kit::faded(look.ground, said_style.color, place.new_strength),
                    ),
                    said,
                );
            }
            None => {
                let _ = text_fit(
                    surface,
                    cx as i32 - said_w / 2,
                    said_y,
                    said_style,
                    said,
                    room,
                );
            }
        }
    }
}

/// One gate's node.
fn draw_node(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    at: usize,
    how: Gate,
    look: &PartLook,
    changed: bool,
    disabled: bool,
) {
    let th = surface.th;
    let drawn = if changed { kit::mark_drawn(look) } else { 1.0 };
    let mark_box = radius * 1.5;
    let mark = |surface: &mut Surface<'_>, which, color| {
        kit::mark(
            surface,
            cx - mark_box / 2.0,
            cy - mark_box / 2.0,
            mark_box,
            which,
            drawn,
            color,
        );
    };
    let number = |surface: &mut Surface<'_>, color| {
        let text = super::super::super::format::text(format_args!("{}", at + 1));
        let style = kit::digits(th.text(11, color));
        let w = paint::measure(text.as_str(), style);
        let _ = paint::text(
            surface,
            libm::roundf(cx) as i32 - w / 2,
            th.text_top(libm::roundf(cy) as i32, 11),
            style,
            text.as_str(),
            w + 1,
        );
    };
    if disabled {
        paint::ring(surface, cx, cy, radius, 1.2, th.line, th.line_alpha.max(40));
        number(surface, th.ink_dim);
        return;
    }
    match how {
        Gate::Passed => {
            let fill = if changed { look.out(0, SHOW_MS) } else { 1.0 };
            paint::fill_circle(surface, cx, cy, radius, th.ok, (40.0 * fill) as u8);
            mark(surface, kit::Mark::Check, th.ok);
        }
        Gate::Asks => {
            paint::ring(surface, cx, cy, radius, 1.6, th.attention, 255);
            number(surface, th.ink);
        }
        Gate::Working => {
            let spin = if look.clock_ms != 0 && !look.at_rest_now() {
                Spin::Turning(Some(look.clock_ms))
            } else {
                Spin::Turning(None)
            };
            spinner::draw_ring(surface, cx, cy, radius * 2.0, spin);
        }
        Gate::Failed => {
            paint::fill_circle(surface, cx, cy, radius, th.attention, 36);
            mark(surface, kit::Mark::Cross, th.attention);
        }
        Gate::Left => {
            paint::ring(surface, cx, cy, radius, 1.2, th.line, th.line_alpha.max(40));
            mark(surface, kit::Mark::Cross, th.ink_soft);
        }
        Gate::Ahead => {
            paint::ring(surface, cx, cy, radius, 1.2, th.line, th.line_alpha.max(40));
            number(surface, th.ink_dim);
        }
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed | ShellPartStateV1::Idle
            if look.trying || look.state != ShellPartStateV1::Idle =>
        {
            look.within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS * 3 / 2))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // The swap ends by itself.
    if tried.state == ShellPartStateV1::Running {
        if look.at_rest_now() {
            look.state = ShellPartStateV1::Done;
            look.from = None;
        } else if look.since_ms >= SWAP_WORK_MS {
            look.state = ShellPartStateV1::Done;
            look.from = Some(ShellPartStateV1::Running);
            look.since_ms -= SWAP_WORK_MS;
        }
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let list = answers(look.state, look.value, look.trying);
    let rects = answer_rects(th, r, list);
    for rect in rects.iter().take(list.len()) {
        out.push(*rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    let with = |state, value| ShellPartsTryV1 {
        state,
        from: Some(look.state),
        at_ms: now_ms,
        was: tried.value,
        value,
        changed_ms: now_ms,
        ..*tried
    };
    Some(match (look.state, look.value, control) {
        (_, LEFT, _) => with(ShellPartStateV1::Idle, 0),
        (ShellPartStateV1::Running, _, _) => return None,
        (ShellPartStateV1::Done | ShellPartStateV1::Failed, _, _) => {
            with(ShellPartStateV1::Idle, 0)
        }
        (_, _, 1) => with(ShellPartStateV1::Idle, LEFT),
        (_, _, 0) => with(ShellPartStateV1::Running, LET_THROUGH),
        _ => return None,
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "approval-gates",
    group: ShellPartGroupV1::Runs,
    name: "承認の関門",
    role: "入れ替えの前の関門を、自動で進める範囲の 6 つの条件（カーネルの外、権限を広げない、署名とハッシュ、検査と比較、だめなら戻る、記録）で並べ、どこを通りどこで止まったかを示す。範囲の外なら本人が通す・断るを答える",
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
