//! message-actions（発言への操作）: what can be done with an answer itself,
//! under its last line: copy it, keep it in a Memo, open the record of the
//! run it came from, and, when it was answered again, step between its
//! versions. Each action says what came of it on the line under the
//! buttons, the old words going up as the new ones come; copying lands a
//! check where its sign was. While the answer still arrives the actions
//! wait, faint.
//!
//! Kept apart from the base group: a reply to the agent ("やり直して") is
//! `reaction-bar`'s and whether it helped is `rating`'s. These actions do
//! not speak to the agent; they act on the answer on this machine.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Icon, Touch};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{PX, line_h};
use super::code_block::{self, Copied};

/// An action of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Action {
    Copy,
    Memo,
    Open,
}

impl Action {
    const ALL: [Self; 3] = [Self::Copy, Self::Memo, Self::Open];

    const fn words(self) -> &'static str {
        match self {
            Self::Copy => "写す",
            Self::Memo => "Memo に残す",
            Self::Open => "記録を開く",
        }
    }
}

/// How high the bar's buttons are.
fn bar_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

/// How wide the button of `action` is, with its sign.
fn action_w(th: &ShellThemeV1, action: Action) -> i32 {
    match action {
        Action::Copy => code_block::copy_w(th),
        _ => paint::measure(action.words(), th.text(11, [0; 3])) + scaled(th, 30),
    }
}

/// Where the actions are in a bar from `x` with its middle at `cy`, and
/// the version's arrows on the line above it (its middle at `top_cy`),
/// ending at `right`.
pub(in super::super) fn rects(
    th: &ShellThemeV1,
    x: i32,
    cy: i32,
    top_cy: i32,
    right: i32,
) -> [ShellRect; 5] {
    let h = bar_h(th);
    let mut at = x;
    let mut out = [ShellRect::EMPTY; 5];
    for (k, action) in Action::ALL.iter().enumerate() {
        let w = action_w(th, *action);
        out[k] = ShellRect {
            x: at,
            y: cy - h / 2,
            w,
            h,
        };
        at += w + scaled(th, 4);
    }
    let arrow = scaled(th, 20);
    out[4] = ShellRect {
        x: right - arrow,
        y: top_cy - h / 2,
        w: arrow,
        h,
    };
    out[3] = ShellRect {
        x: right - arrow * 2 - scaled(th, 30),
        ..out[4]
    };
    out
}

/// An action's button in `r`, lit `lit`, held `pressed`, faint `dim`.
fn draw_action(
    surface: &mut Surface<'_>,
    r: ShellRect,
    action: Action,
    lit: f32,
    pressed: bool,
    dim: bool,
) {
    let th = surface.th;
    if (lit > 0.0 || pressed) && !dim {
        let wash = if pressed {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let cy = r.y + r.h / 2 + i32::from(pressed);
    let ink = if dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_faint, th.ink, lit)
    };
    let icon_x = r.x + scaled(&th, 11);
    let kit_icon = match action {
        Action::Memo => Icon::Note,
        _ => Icon::Launch,
    };
    kit::inside(surface, r, |surface, at| {
        widgets::icon(surface, kit_icon, icon_x + at.x - r.x, cy + at.y - r.y, ink);
    });
    let _ = paint::text(
        surface,
        r.x + scaled(&th, 22),
        th.text_top(cy, 11),
        th.text(11, ink),
        action.words(),
        r.w - scaled(&th, 22),
    );
}

/// The arrow between versions in `r`, pointing left or right.
fn draw_arrow(surface: &mut Surface<'_>, r: ShellRect, left: bool, lit: f32, usable: bool) {
    let th = surface.th;
    if lit > 0.0 && usable {
        paint::fill_round_rect(
            surface,
            r,
            scaled(&th, 5),
            th.line,
            (f32::from(Touch::Hover.wash()) * lit) as u8,
        );
    }
    let ink = if usable {
        paint::mix(th.ink_faint, th.ink, lit)
    } else {
        th.ink_dim
    };
    let (cx, cy) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
    let arm = scaled(&th, 4) as f32;
    let dir = if left { 1.0 } else { -1.0 };
    let alpha = if usable { 255 } else { 110 };
    paint::line(
        surface,
        (cx + dir * arm * 0.5, cy - arm),
        (cx - dir * arm * 0.5, cy),
        1.4,
        ink,
        alpha,
    );
    paint::line(
        surface,
        (cx - dir * arm * 0.5, cy),
        (cx + dir * arm * 0.5, cy + arm),
        1.4,
        ink,
        alpha,
    );
}

// ---- the sample: the end of the answer about accept4 ------------------------------------

/// The last line of each version of the sample's answer.
const ENDS: [&str; 2] = [
    "…入れても再起動は要りません。",
    "…前の版には pkg undo で戻せます。",
];
const SAID_COPY: &str = "答えを写しました";
const SAID_MEMO: &str = "Memo「accept4 の調べ」に残しました";
const SAID_OPEN: &str = "transcript.jsonl の 212 行目を開きました";
const SAID_NO_MEMO: &str = "Memo を開いていないので残せません";
const SAID_WAIT: &str = "答えが届き終わってから使えます";

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        scaled(th, 8) + line_h(th) + scaled(th, 4) + bar_h(th) + scaled(th, 22),
    )
}

/// The parts of the sample: the answer's last line, the bar, the line of
/// what came of an action.
fn places(th: &ShellThemeV1, r: ShellRect) -> (i32, i32, i32) {
    let end_cy = r.y + scaled(th, 4) + line_h(th) / 2;
    let bar_cy = end_cy + line_h(th) / 2 + scaled(th, 4) + bar_h(th) / 2;
    let said_cy = bar_cy + bar_h(th) / 2 + scaled(th, 10);
    (end_cy, bar_cy, said_cy)
}

/// What the sample shows at one moment.
struct Bar<'a> {
    version: usize,
    /// The version before and how far the answer's line has changed.
    version_was: Option<(usize, f32)>,
    copied: (Copied, Copied, f32, f32),
    said: &'a str,
    said_was: Option<(&'a str, f32)>,
    said_ink: Rgb,
    dim: bool,
    /// How lit each control is, and which one is held.
    lit: [f32; 5],
    held: Option<u8>,
}

fn draw_bar(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, bar: &Bar<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let (end_cy, bar_cy, said_cy) = places(&th, r);
    // The answer's last line, for what the bar belongs to.
    let style = th.text(PX, th.ink_soft);
    let at = rects(&th, r.x, bar_cy, end_cy, r.right());
    let line = ShellRect {
        x: r.x,
        y: end_cy - line_h(&th) / 2,
        w: at[3].x - scaled(&th, 6) - r.x,
        h: line_h(&th),
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.8;
    let x = r.x + scaled(&th, 4);
    match bar.version_was.filter(|(_, t)| *t < 1.0) {
        Some((was, t)) => kit::text_swap(
            surface,
            line,
            x,
            th.text_top(end_cy, PX),
            Some((ENDS[was], style)),
            (ENDS[bar.version], style),
            t,
            travel,
            ground,
        ),
        None => {
            let _ = kit::text_in(
                surface,
                line,
                x,
                th.text_top(end_cy, PX),
                style,
                ENDS[bar.version],
            );
        }
    }
    let (now, was, t, drawn) = bar.copied;
    code_block::draw_copy(
        surface,
        at[0],
        now,
        was,
        t,
        drawn,
        bar.lit[0],
        bar.held == Some(0),
        bar.dim,
        ground,
    );
    for (k, action) in [Action::Memo, Action::Open].iter().enumerate() {
        draw_action(
            surface,
            at[k + 1],
            *action,
            bar.lit[k + 1],
            bar.held == Some(k as u8 + 1),
            bar.dim,
        );
    }
    // The versions.
    let count =
        super::super::super::format::text(format_args!("{} / {}", bar.version + 1, ENDS.len()));
    let count_style = kit::digits(th.text(11, if bar.dim { th.ink_dim } else { th.ink_faint }));
    let cw = paint::measure(count.as_str(), count_style);
    let mid = (at[3].right() + at[4].x) / 2;
    let _ = paint::text(
        surface,
        mid - cw / 2,
        th.text_top(end_cy, 11),
        count_style,
        count.as_str(),
        cw + 1,
    );
    draw_arrow(
        surface,
        at[3],
        true,
        bar.lit[3],
        !bar.dim && bar.version > 0,
    );
    draw_arrow(
        surface,
        at[4],
        false,
        bar.lit[4],
        !bar.dim && bar.version + 1 < ENDS.len(),
    );
    // What came of the last action.
    let said = ShellRect {
        x: r.x,
        y: said_cy - scaled(&th, 9),
        w: r.w,
        h: scaled(&th, 18),
    };
    let note = th.text(11, bar.said_ink);
    kit::text_swap(
        surface,
        said,
        x,
        th.text_top(said_cy, 11),
        bar.said_was
            .filter(|(_, t)| *t < 1.0)
            .map(|(w, _)| (w, th.text(11, th.ink_faint))),
        (bar.said, note),
        bar.said_was.map_or(1.0, |(_, t)| t),
        travel * 0.8,
        ground,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let t = look.out(0, MOVE_MS);
    let (copied, said, said_ink, said_was) = match state {
        ShellPartStateV1::Done => (
            (Copied::Done, Copied::Not, t, kit::mark_drawn(look)),
            SAID_COPY,
            th.ink_soft,
            Some(("", t)),
        ),
        ShellPartStateV1::Failed => (
            (Copied::Not, Copied::Not, 1.0, 1.0),
            SAID_NO_MEMO,
            th.attention,
            Some(("", t)),
        ),
        ShellPartStateV1::Disabled => (
            (Copied::Not, Copied::Not, 1.0, 1.0),
            SAID_WAIT,
            th.ink_dim,
            None,
        ),
        _ => ((Copied::Not, Copied::Not, 1.0, 1.0), "", th.ink_faint, None),
    };
    let mut lit = [0.0; 5];
    let mut held = None;
    match state {
        ShellPartStateV1::Hover => lit[0] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            lit[1] = 1.0;
            held = Some(1);
        }
        _ => {}
    }
    let bar = Bar {
        version: 1,
        version_was: None,
        copied,
        said,
        said_was,
        said_ink,
        dim: state == ShellPartStateV1::Disabled,
        lit,
        held,
    };
    draw_bar(surface, r, look, &bar);
}

// ---- the sample to try: every action, and the versions ------------------------------------

/// The sample's value: the version shown (bit 0: the first), then the last
/// action pressed (bits 1 and 2: none, copy, Memo, open).
const FIRST: u16 = 1;
const LAST: u16 = 6;

fn last_of(v: u16) -> u16 {
    (v & LAST) >> 1
}

fn said_of(v: u16) -> &'static str {
    match last_of(v) {
        1 => SAID_COPY,
        2 => SAID_MEMO,
        3 => SAID_OPEN,
        _ => "",
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let t = eased(since, 0, MOVE_MS);
    let version = if v & FIRST != 0 { 0 } else { 1 };
    let version_was = if was & FIRST != 0 { 0 } else { 1 };
    let of = |value: u16| {
        if last_of(value) == 1 {
            Copied::Done
        } else {
            Copied::Not
        }
    };
    let changed = since.is_some();
    let bar = Bar {
        version,
        version_was: (version != version_was && changed).then_some((version_was, t)),
        copied: (
            of(v),
            of(was),
            if of(v) != of(was) { t } else { 1.0 },
            landed(since),
        ),
        said: said_of(v),
        said_was: (said_of(v) != said_of(was) && changed).then_some((said_of(was), t)),
        said_ink: th.ink_soft,
        dim: false,
        lit: core::array::from_fn(|k| look.lit(k as u8)),
        held: look
            .touch
            .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(at)),
    };
    draw_bar(surface, r, look, &bar);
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

/// How long a change of the bar shows.
const CHANGE_MS: u64 = SHOW_MS + kit::MARK_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(CHANGE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let (end_cy, bar_cy, _) = places(th, r);
        for rect in rects(th, r.x, bar_cy, end_cy, r.right()) {
            out.push(rect);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let next = match control {
        0..=2 => (v & !LAST) | ((u16::from(control) + 1) << 1),
        3 if v & FIRST == 0 => v | FIRST,
        4 if v & FIRST != 0 => v & !FIRST,
        _ => return None,
    };
    // Pressed again, an action says so again.
    Some(ShellPartsTryV1 {
        was: if next == v { v & !LAST } else { v },
        value: next,
        changed_ms: now_ms,
        ..*tried
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "message-actions",
    group: ShellPartGroupV1::Chat,
    name: "発言への操作",
    role: "答えそのものへの操作: 写す、Memo に残す、実行の記録を開く、言い直した版を行き来する",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: CHANGE_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
