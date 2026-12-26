//! code-block（コードの区画）: code, or a change to it, as an answer shows
//! it: a head with its kind and path and the button that copies it, then
//! its lines in the fixed face with their numbers. A change tints the lines
//! it adds and takes out as the terminal colors `git diff`: what is added
//! in the look's "in order" color, what goes in its horizon color, the
//! lines that say where in the file plain and faint; a comment is half way
//! to the ground, as the terminal's faint ink. Lines that come while the
//! answer is still arriving come up one after another; nothing is shown
//! before its record has arrived. Copied, a check lands where the button's
//! word was; a copy that failed says so with a cross. A line too long for
//! its room fades out at the right end.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, QUIET_MS, arrived, coming};

/// What a line of code is to a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Tint {
    /// A line as it is, or code that is not a change.
    Plain,
    /// A line the change adds.
    Added,
    /// A line the change takes out.
    Removed,
    /// A line that says where in the file the change is.
    Hunk,
}

/// One line of a block: its number in the file (0: none), how it stands
/// to the change, and its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Line<'a> {
    pub no: u32,
    pub tint: Tint,
    pub text: &'a str,
}

/// The size of code's words.
const PX: u16 = 12;

fn ink_of(th: &ShellThemeV1, tint: Tint) -> Rgb {
    match tint {
        Tint::Plain => th.term_ink,
        Tint::Added => th.ok,
        Tint::Removed => th.brand_low,
        Tint::Hunk => th.ink_faint,
    }
}

/// Where a comment starts in `text` (`//`, or `#` at the start or after a
/// space), if it has one.
fn comment_at(text: &str) -> Option<usize> {
    let slash = text.find("//");
    let hash = text
        .char_indices()
        .find(|(at, ch)| *ch == '#' && (*at == 0 || text[..*at].ends_with(' ')))
        .map(|(at, _)| at);
    match (slash, hash) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The words of a line of code at `x`, their middle at `cy`, cut to `clip`,
/// in the color of `tint`; a comment half way to `ground`. `strength` fades
/// all of it in from `ground`. Returns where they end.
pub(in super::super) fn draw_code_text(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    text: &str,
    tint: Tint,
    ground: Rgb,
    strength: f32,
) -> i32 {
    let th = surface.th;
    let ink = kit::faded(ground, ink_of(&th, tint), strength);
    let style = kit::digits(th.text(PX, ink));
    let top = th.text_top(cy, PX);
    let (code, comment) = match comment_at(text).filter(|_| tint != Tint::Hunk) {
        Some(at) => text.split_at(at),
        None => (text, ""),
    };
    let mut end = x + kit::text_in(surface, clip, x, top, style, code);
    if !comment.is_empty() {
        let faint = kit::digits(th.text(PX, paint::mix(ground, ink, 0.5)));
        end += kit::text_in(surface, clip, end, top, faint, comment);
    }
    end
}

/// How high a line of a block is.
pub(in super::super) fn line_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

/// How wide the column of numbers and signs is.
fn gutter_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 34)
}

/// The lines of a block from `y` in `body`, each line `k` coming up as
/// `since[k]` says (`None`: there). A line longer than the room fades out at
/// its right end.
pub(in super::super) fn draw_lines(
    surface: &mut Surface<'_>,
    body: ShellRect,
    y: i32,
    lines: &[Line<'_>],
    since: &dyn Fn(usize) -> Option<u64>,
    ground: Rgb,
    strength: f32,
) {
    let th = surface.th;
    let lh = line_h(&th);
    let gw = gutter_w(&th);
    let numbers = kit::digits(th.text(11, [0; 3]));
    for (k, line) in lines.iter().enumerate() {
        let (dy, coming_in) = coming(&th, since(k));
        let s = coming_in * strength;
        if s <= 0.0 {
            continue;
        }
        let row = ShellRect {
            x: body.x,
            y: y + k as i32 * lh + dy,
            w: body.w,
            h: lh,
        };
        let row_clip = kit::intersect(row, body);
        if row_clip.is_empty() {
            continue;
        }
        let tinted = match line.tint {
            Tint::Added => Some(th.ok),
            Tint::Removed => Some(th.brand_low),
            _ => None,
        };
        if let Some(color) = tinted {
            paint::blend_rect(surface, row_clip, color, (26.0 * s) as u8);
        }
        let cy = row.y + lh / 2;
        if line.no != 0 {
            let no = format::text(format_args!("{}", line.no));
            let style = kit::digits(th.text(11, kit::faded(ground, th.ink_dim, s)));
            let w = paint::measure(no.as_str(), numbers);
            let _ = kit::text_in(
                surface,
                row_clip,
                row.x + gw - scaled(&th, 12) - w,
                th.text_top(cy, 11),
                style,
                no.as_str(),
            );
        }
        // The sign of an added or a taken out line, drawn as strokes: the
        // fixed face's signs are too small at this size.
        if matches!(line.tint, Tint::Added | Tint::Removed) {
            let color = kit::faded(ground, ink_of(&th, line.tint), s);
            let arm = scaled(&th, 3);
            let sx = row.x + gw - scaled(&th, 7);
            let bar = kit::intersect(
                ShellRect {
                    x: sx - arm,
                    y: cy,
                    w: arm * 2 + 1,
                    h: 1,
                },
                row_clip,
            );
            paint::fill_rect(surface, bar, color);
            if line.tint == Tint::Added {
                let up = kit::intersect(
                    ShellRect {
                        x: sx,
                        y: cy - arm,
                        w: 1,
                        h: arm * 2 + 1,
                    },
                    row_clip,
                );
                paint::fill_rect(surface, up, color);
            }
        }
        let text_clip = ShellRect {
            x: row.x + gw,
            w: row.w - gw,
            ..row_clip
        };
        let text_clip = kit::intersect(text_clip, row_clip);
        let end = draw_code_text(
            surface,
            text_clip,
            row.x + gw + scaled(&th, 2),
            cy,
            line.text,
            line.tint,
            ground,
            s,
        );
        // Words that run past the room fade out toward its end.
        if end > text_clip.right() {
            let fade = scaled(&th, 18).min(text_clip.w);
            let under = match tinted {
                Some(color) => paint::mix(ground, color, 26.0 * s / 255.0),
                None => ground,
            };
            for i in 0..fade {
                paint::blend_rect(
                    surface,
                    ShellRect {
                        x: text_clip.right() - fade + i,
                        y: row_clip.y,
                        w: 1,
                        h: row_clip.h,
                    },
                    under,
                    (255 * (i + 1) / fade) as u8,
                );
            }
        }
    }
}

/// The small sign of copying: two sheets, one over the other.
fn draw_copy_sign(surface: &mut Surface<'_>, x: i32, cy: i32, ink: Rgb) {
    let th = surface.th;
    let s = scaled(&th, 8);
    let off = scaled(&th, 3);
    paint::stroke_round_rect(
        surface,
        ShellRect {
            x,
            y: cy - s / 2 - off / 2 + off,
            w: s,
            h: s,
        },
        2,
        ink,
        150,
    );
    paint::stroke_round_rect(
        surface,
        ShellRect {
            x: x + off,
            y: cy - s / 2 - off / 2,
            w: s,
            h: s,
        },
        2,
        ink,
        255,
    );
}

/// What the copy button says it came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Copied {
    Not,
    Done,
    Failed,
}

impl Copied {
    const fn words(self) -> &'static str {
        match self {
            Self::Not => "写す",
            Self::Done => "写しました",
            Self::Failed => "写せません",
        }
    }
}

/// How wide the copy button is.
pub(in super::super) fn copy_w(th: &ShellThemeV1) -> i32 {
    paint::measure(Copied::Done.words(), th.text(11, [0; 3])) + scaled(th, 26)
}

/// The copy button in `r`: lit `lit`, held `pressed`, saying what came of
/// copying, changed from `was` `t` (eased) of the way, its mark drawn
/// `drawn` of the way.
pub(in super::super) fn draw_copy(
    surface: &mut Surface<'_>,
    r: ShellRect,
    now: Copied,
    was: Copied,
    t: f32,
    drawn: f32,
    lit: f32,
    pressed: bool,
    dim: bool,
    ground: Rgb,
) {
    let th = surface.th;
    if lit > 0.0 || pressed {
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
    let sign_x = r.x + scaled(&th, 6);
    let words_x = sign_x + scaled(&th, 15);
    match now {
        Copied::Not => draw_copy_sign(surface, sign_x, cy, ink),
        Copied::Done | Copied::Failed => {
            let size = scaled(&th, 11) as f32;
            kit::mark(
                surface,
                sign_x as f32,
                cy as f32 - size / 2.0,
                size,
                if now == Copied::Done {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                drawn,
                if now == Copied::Done {
                    th.ok
                } else {
                    th.attention
                },
            );
        }
    }
    let color = match now {
        Copied::Failed => th.attention,
        _ => ink,
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let old = (was != now).then(|| (was.words(), th.text(11, ink)));
    kit::text_swap(
        surface,
        r,
        words_x,
        th.text_top(cy, 11),
        old,
        (now.words(), th.text(11, color)),
        t,
        travel,
        ground,
    );
}

/// A block's head in `r` (its top row): the kind of code in a small tag and
/// its path after it, cut to leave room for the copy button.
pub(in super::super) fn draw_head(
    surface: &mut Surface<'_>,
    r: ShellRect,
    kind: &str,
    path: &str,
    right: i32,
    ground: Rgb,
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    let tag_style = th.text(11, th.ink_soft);
    let tag_w = paint::measure(kind, tag_style) + scaled(&th, 12);
    let tag = ShellRect {
        x: r.x,
        y: cy - scaled(&th, 8),
        w: tag_w,
        h: scaled(&th, 16),
    };
    paint::stroke_round_rect(surface, tag, scaled(&th, 4), th.line, th.line_alpha.max(40));
    let _ = paint::text(
        surface,
        tag.x + scaled(&th, 6),
        th.text_top(cy, 11),
        tag_style,
        kind,
        tag_w,
    );
    let px = tag.right() + scaled(&th, 8);
    let style = kit::digits(th.text(11, th.ink_faint));
    let room = (right - px).max(0);
    let shown = ai_answer::fit(path, style, room);
    let _ = kit::text_in(
        surface,
        ShellRect {
            x: px,
            w: room,
            ..r
        },
        px,
        th.text_top(cy, 11),
        style,
        &shown,
    );
    let _ = ground;
}

// ---- the sample: the change that stops the busy accept4 ---------------------------------

const KIND_DIFF: &str = "差分";
const KIND_FILE: &str = "Rust";
const PATH: &str = "displayos/src/runtime/listen.rs";

const DIFF: [Line<'static>; 7] = [
    Line {
        no: 0,
        tint: Tint::Hunk,
        text: "@@ fn wait_peer @@",
    },
    Line {
        no: 40,
        tint: Tint::Plain,
        text: "loop {",
    },
    Line {
        no: 41,
        tint: Tint::Removed,
        text: "  match try_accept(fd) {",
    },
    Line {
        no: 41,
        tint: Tint::Added,
        text: "  match accept_wait(fd) {",
    },
    Line {
        no: 42,
        tint: Tint::Plain,
        text: "    Some(c) => return c,",
    },
    Line {
        no: 43,
        tint: Tint::Removed,
        text: "    None => continue, // 空回り",
    },
    Line {
        no: 43,
        tint: Tint::Added,
        text: "    None => {} // 来るまで待つ",
    },
];

const FILE: [Line<'static>; 7] = [
    Line {
        no: 38,
        tint: Tint::Plain,
        text: "fn wait_peer(fd: Fd) -> Conn {",
    },
    Line {
        no: 39,
        tint: Tint::Plain,
        text: "  // 接続が来るまで眠る",
    },
    Line {
        no: 40,
        tint: Tint::Plain,
        text: "  loop {",
    },
    Line {
        no: 41,
        tint: Tint::Plain,
        text: "    match accept_wait(fd) {",
    },
    Line {
        no: 42,
        tint: Tint::Plain,
        text: "      Some(c) => return c,",
    },
    Line {
        no: 43,
        tint: Tint::Plain,
        text: "      None => {}",
    },
    Line {
        no: 44,
        tint: Tint::Plain,
        text: "    }",
    },
];

/// When each line of the sample arrives while the answer comes.
const ARRIVALS: [u64; 7] = [0, 120, 240, 360, 900, 1_020, 1_140];
/// How many lines the running state on its own has.
const RUNNING_LINES: usize = 4;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + line_h(th) * DIFF.len() as i32 + scaled(th, 10),
    )
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = size(th);
    (w, h + scaled(th, 30))
}

fn copy_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = copy_w(th);
    ShellRect {
        x: r.right() - scaled(th, 4) - w,
        y: r.y + scaled(th, 4),
        w,
        h: head_h(th) - scaled(th, 8),
    }
}

/// The block's card in `r` with its head; returns where its lines go.
fn draw_frame(surface: &mut Surface<'_>, r: ShellRect, kind: &str, dim: bool) -> ShellRect {
    let th = surface.th;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(
        surface,
        r,
        th.radius(),
        th.line,
        if dim {
            th.line_alpha.max(24) / 2
        } else {
            th.line_alpha.max(24)
        },
    );
    let pad = scaled(&th, 10);
    let head = ShellRect {
        x: r.x + pad,
        y: r.y,
        w: r.w - pad * 2,
        h: head_h(&th),
    };
    let copy = copy_rect(&th, r);
    draw_head(surface, head, kind, PATH, copy.x - scaled(&th, 6), th.card);
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + 1,
            y: r.y + head_h(&th) - 1,
            w: r.w - 2,
            h: 1,
        },
        th.line,
        th.line_alpha.max(20),
    );
    ShellRect {
        x: r.x + scaled(&th, 2),
        y: r.y + head_h(&th) + scaled(&th, 4),
        w: r.w - scaled(&th, 10),
        h: r.h - head_h(&th) - scaled(&th, 8),
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let since = moving.then_some(look.since_ms);
    let body = draw_frame(surface, r, KIND_DIFF, state == ShellPartStateV1::Disabled);
    let copy = copy_rect(&th, r);
    let lines: &[Line<'_>] = if state == ShellPartStateV1::Running {
        &DIFF[..RUNNING_LINES]
    } else {
        &DIFF
    };
    let arrival = |k: usize| -> Option<u64> {
        let t = since?;
        if state != ShellPartStateV1::Running {
            return None;
        }
        let at = ARRIVALS[k];
        // Not come yet (`Some(0)` is unseen), coming, or there.
        (t < at + SHOW_MS).then(|| t.saturating_sub(at))
    };
    draw_lines(surface, body, body.y, lines, &arrival, th.card, 1.0);
    // The head's right end: what copying came to, or the ring while lines
    // still come.
    match state {
        ShellPartStateV1::Running => {
            let (_, quiet) = arrived(&ARRIVALS[..RUNNING_LINES], since.unwrap_or(u64::MAX));
            let cy = copy.y + copy.h / 2;
            ai_answer::draw_live(surface, copy.right() - scaled(&th, 10), cy, look, quiet);
            let style = th.text(11, th.ink_faint);
            let words = "届いています";
            let w = paint::measure(words, style);
            let _ = paint::text(
                surface,
                copy.right() - scaled(&th, 20) - w,
                th.text_top(cy, 11),
                style,
                words,
                w + 1,
            );
        }
        _ => {
            let (now, lit, pressed) = match state {
                ShellPartStateV1::Done => (Copied::Done, 0.0, false),
                ShellPartStateV1::Failed => (Copied::Failed, 0.0, false),
                ShellPartStateV1::Hover => (Copied::Not, look.out(0, TOUCH_MS), false),
                ShellPartStateV1::Pressed => (Copied::Not, 1.0, true),
                _ => (Copied::Not, 0.0, false),
            };
            let changed = matches!(state, ShellPartStateV1::Done | ShellPartStateV1::Failed);
            draw_copy(
                surface,
                copy,
                now,
                if changed { Copied::Not } else { now },
                look.out(0, MOVE_MS),
                kit::mark_drawn(look),
                lit,
                pressed,
                state == ShellPartStateV1::Disabled,
                th.card,
            );
        }
    }
}

// ---- the sample to try: copy, and the change or the whole ------------------------------

/// The sample's value: the whole file is shown instead of the change, and
/// what the last copy came to.
const WHOLE: u16 = 1;
const COPIED: u16 = 2;

fn view_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let words = "全体を見る";
    let w = widgets::button_width(th, words);
    let h = scaled(th, 24);
    ShellRect {
        x: r.x,
        y: r.bottom() - h,
        w,
        h,
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let card = ShellRect {
        h: r.h - scaled(&th, 30),
        ..r
    };
    let (now, was) = (look.value, look.was);
    let since = value_since(look);
    let whole = now & WHOLE != 0;
    let body = draw_frame(
        surface,
        card,
        if whole { KIND_FILE } else { KIND_DIFF },
        false,
    );
    // The change and the whole file make way for each other.
    let swapped = (now ^ was) & WHOLE != 0;
    let t = if swapped {
        eased(since, 0, MOVE_MS)
    } else {
        1.0
    };
    let (shown, before) = if whole {
        (&FILE, &DIFF)
    } else {
        (&DIFF, &FILE)
    };
    if t < 1.0 {
        draw_lines(surface, body, body.y, before, &|_| None, th.card, 1.0 - t);
    }
    let rows = |k: usize| -> Option<u64> {
        let s = since.filter(|_| swapped)?;
        let delay = k as u64 * STAGGER_MS / 2;
        (s < delay + SHOW_MS).then(|| s.saturating_sub(delay))
    };
    draw_lines(surface, body, body.y, shown, &rows, th.card, 1.0);
    let copy = copy_rect(&th, card);
    let changed = (now ^ was) & COPIED != 0;
    let touch = look.touch_of(0);
    let of = |value: u16| {
        if value & COPIED != 0 {
            Copied::Done
        } else {
            Copied::Not
        }
    };
    draw_copy(
        surface,
        copy,
        of(now),
        of(was),
        if changed {
            eased(since, 0, MOVE_MS)
        } else {
            1.0
        },
        landed(since.filter(|_| changed)),
        widgets::touch_amount(touch, None, false),
        touch == Touch::Pressed,
        false,
        th.card,
    );
    let view = view_rect(&th, r);
    let vt = look.touch_of(1);
    widgets::button(
        surface,
        view,
        if whole {
            "差分を見る"
        } else {
            "全体を見る"
        },
        widgets::ButtonLevel::Normal,
        widgets::touch_amount(vt, None, false),
        vt == Touch::Pressed,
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

/// How long a change of the sample shows.
const CHANGE_MS: u64 = MOVE_MS + SHOW_MS + kit::MARK_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(CHANGE_MS + STAGGER_MS * 4);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => {
            look.within(ARRIVALS[RUNNING_LINES - 1] + QUIET_MS.max(SHOW_MS))
        }
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let card = ShellRect {
            h: r.h - scaled(th, 30),
            ..r
        };
        out.push(copy_rect(th, card));
        out.push(view_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    match control {
        // Copied again, the mark lands again.
        0 => Some(ShellPartsTryV1 {
            was: v & !COPIED,
            value: v | COPIED,
            changed_ms: now_ms,
            ..*tried
        }),
        // Another view is not what was copied.
        1 => Some(tried.valued((v ^ WHOLE) & !COPIED, now_ms)),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "code-block",
    group: ShellPartGroupV1::Chat,
    name: "コードの区画",
    role: "答えや差分の中のコード。行の番号と種類の札、写すボタンがあり、差分は端末の git diff と同じ色の決まりで示す",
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
    play_ms: ARRIVALS[RUNNING_LINES - 1] + QUIET_MS + SHOW_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};
