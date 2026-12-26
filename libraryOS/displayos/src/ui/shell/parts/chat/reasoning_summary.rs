//! reasoning-summary（判断の要約）: what an agent decided, in one line,
//! with a closed row under it that says how many reasons and open
//! questions it has. Pressed, the row opens: the reasons come down one
//! after another, each with the kind of record it rests on, then what was
//! not checked, in the attention color. While the agent still writes its
//! reasons they come in as their records arrive, under a turning ring. An
//! answer without a record of its reasons says so, and the row does not
//! open.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::select;
use super::super::base::spinner::{self, Spin};
use super::super::base::text_field::{eased, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::{self, PX, RichLine, coming, draw_rich, line_h, wrap_rich};
use super::cited_answer::Kind;

/// A reason and the kind of record it rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Reason<'a> {
    pub text: &'a str,
    pub rests_on: Option<Kind>,
}

/// How high the toggle row is.
fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

/// How high a reason's line is.
fn reason_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 19)
}

/// How high what was not checked is, with its heading.
fn open_q_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 38)
}

/// How high the opened part is with `n` reasons.
fn body_h(th: &ShellThemeV1, n: usize) -> i32 {
    scaled(th, 4) + reason_h(th) * n as i32 + scaled(th, 4) + open_q_h(th)
}

/// One reason's line at `y` from `x`, `w` wide, numbered `n`, coming in as
/// `coming` says.
fn draw_reason(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    y: i32,
    w: i32,
    n: usize,
    reason: &Reason<'_>,
    coming: (i32, f32),
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = coming;
    if strength <= 0.0 {
        return;
    }
    let cy = y + dy + reason_h(&th) / 2;
    let number = format::text(format_args!("{n}"));
    let nstyle = kit::digits(th.text(11, kit::faded(ground, th.ink_faint, strength)));
    let _ = kit::text_in(
        surface,
        clip,
        x,
        th.text_top(cy, 11),
        nstyle,
        number.as_str(),
    );
    let tx = x + scaled(&th, 14);
    // The kind of record at the right end, when there is one.
    let mut right = x + w;
    if let Some(kind) = reason.rests_on {
        let style = th.text(10, kit::faded(ground, th.ink_faint, strength));
        let kw = paint::measure(kind.words(), style) + scaled(&th, 10);
        let tag = ShellRect {
            x: right - kw,
            y: cy - scaled(&th, 7),
            w: kw,
            h: scaled(&th, 14),
        };
        let tag = kit::intersect(tag, clip);
        if !tag.is_empty() {
            paint::stroke_round_rect(
                surface,
                tag,
                scaled(&th, 3),
                th.line,
                (f32::from(th.line_alpha.max(40)) * strength) as u8,
            );
            let _ = kit::text_in(
                surface,
                tag,
                tag.x + scaled(&th, 5),
                th.text_top(cy, 10),
                style,
                kind.words(),
            );
        }
        right -= kw + scaled(&th, 6);
    }
    let style = th.text(12, kit::faded(ground, th.ink_soft, strength));
    let shown = ai_answer::fit(reason.text, style, (right - tx).max(0));
    let mut lines = [RichLine::EMPTY; 1];
    let _ = wrap_rich(&shown, style, i32::MAX / 2, &mut lines);
    let _ = draw_rich(surface, clip, tx, cy, lines[0], style, ground);
}

/// What an opened summary shows at one moment.
struct Open<'a> {
    /// How far it is open, 0.0 to 1.0.
    open: f32,
    /// The reasons that have arrived, and since when each did.
    reasons: &'a [Reason<'a>],
    since: &'a dyn Fn(usize) -> Option<u64>,
    /// What was not checked, and since when it came.
    open_q: Option<(&'a str, Option<u64>)>,
}

/// The summary in `r`: the decision, the row, and what is open of the rest.
fn draw_summary(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    decision: &str,
    row_words: (&str, &str),
    ring: Option<Option<u64>>,
    lit: f32,
    dim: bool,
    body: &Open<'_>,
) {
    let th = surface.th;
    let ground = look.ground;
    let lh = line_h(&th);
    let x = r.x + scaled(&th, 4);
    let w = r.w - scaled(&th, 8);
    let style = th.text(PX, if dim { th.ink_soft } else { th.ink });
    let mut lines = [RichLine::EMPTY; 2];
    let _ = wrap_rich(decision, style, w, &mut lines);
    let _ = draw_rich(
        surface,
        r,
        x,
        r.y + lh / 2 + scaled(&th, 2),
        lines[0],
        style,
        ground,
    );
    // The row that opens the rest.
    let row = ShellRect {
        x: r.x,
        y: r.y + lh + scaled(&th, 4),
        w: r.w,
        h: row_h(&th),
    };
    if lit > 0.0 && !dim {
        paint::fill_round_rect(surface, row, scaled(&th, 5), th.line, (18.0 * lit) as u8);
    }
    let cy = row.y + row.h / 2;
    let chev_x = row.x + scaled(&th, 10);
    let ink = if dim { th.ink_dim } else { th.ink_faint };
    match ring {
        Some(clock) => spinner::draw_ring(
            surface,
            chev_x as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Spin::Turning(clock),
        ),
        None => select::draw_chevron(surface, chev_x, cy, body.open, ink),
    }
    let (what, count) = row_words;
    let tx = row.x + scaled(&th, 22);
    let what_style = th
        .text(12, if dim { th.ink_dim } else { th.ink_soft })
        .semibold();
    let ww = paint::text(
        surface,
        tx,
        th.text_top(cy, 12),
        what_style,
        what,
        row.right() - tx,
    );
    let _ = paint::text(
        surface,
        tx + ww + scaled(&th, 8),
        th.text_top(cy, 11),
        th.text(11, ink),
        count,
        (row.right() - tx - ww - scaled(&th, 8)).max(0),
    );
    // The rest, as far as it is open.
    let full = body_h(&th, body.reasons.len().max(1));
    let h = libm::roundf(full as f32 * body.open.clamp(0.0, 1.0)) as i32;
    if h <= 0 {
        return;
    }
    let area = kit::intersect(
        ShellRect {
            x: r.x,
            y: row.bottom(),
            w: r.w,
            h,
        },
        r,
    );
    let mut y = row.bottom() + scaled(&th, 4);
    for (k, reason) in body.reasons.iter().enumerate() {
        draw_reason(
            surface,
            area,
            x + scaled(&th, 8),
            y,
            w - scaled(&th, 8),
            k + 1,
            reason,
            coming(&th, (body.since)(k)),
            ground,
        );
        y += reason_h(&th);
    }
    if let Some((q, since)) = body.open_q {
        let (dy, strength) = coming(&th, since);
        if strength > 0.0 {
            let qy = y + scaled(&th, 4) + dy;
            let mark = ShellRect {
                x: x + scaled(&th, 8),
                y: qy,
                w: scaled(&th, 2),
                h: open_q_h(&th) - scaled(&th, 4),
            };
            let mark = kit::intersect(mark, area);
            if !mark.is_empty() {
                paint::fill_rect(surface, mark, kit::faded(ground, th.attention, strength));
            }
            let hx = x + scaled(&th, 16);
            let hy = qy + scaled(&th, 8);
            let _ = kit::text_in(
                surface,
                area,
                hx,
                th.text_top(hy, 11),
                th.text(11, kit::faded(ground, th.attention, strength)),
                "確かめていないこと",
            );
            let _ = kit::text_in(
                surface,
                area,
                hx,
                th.text_top(hy + scaled(&th, 16), 12),
                th.text(12, kit::faded(ground, th.ink_soft, strength)),
                q,
            );
        }
    }
}

// ---- the sample: why it waits for the connection --------------------------------------

const DECISION: &str = "接続が来るまで待つ形に変えると判断しました";
const REASONS: [Reason<'static>; 3] = [
    Reason {
        text: "待機中も `accept4` を毎秒 約 5,000 回",
        rests_on: Some(Kind::Calls),
    },
    Reason {
        text: "戻り値はすべて `EAGAIN` で、待っていない",
        rests_on: Some(Kind::Calls),
    },
    Reason {
        text: "待つ形なら接続が来るまで眠れる",
        rests_on: Some(Kind::File),
    },
];
const OPEN_Q: &str = "接続が多いときの遅れは測っていません";
const ROW: &str = "どう判断したか";
const COUNTS: &str = "理由 3 · 確かめていないこと 1";
/// When each reason's record arrives while the agent writes them.
const ARRIVALS: [u64; 4] = [200, 700, 1_300, 1_900];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 272),
        line_h(th) + scaled(th, 4) + row_h(th) + body_h(th, REASONS.len()),
    )
}

/// Since when reason `k` came in, rows that open one after another.
fn opening(t: Option<u64>, k: usize) -> Option<u64> {
    let t = t?;
    let start = STAGGER_MS * k as u64;
    (t < start + SHOW_MS).then(|| t.saturating_sub(start))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let state = look.state;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    match state {
        ShellPartStateV1::Pressed => {
            // Pressed, it opens: the rest comes down, the reasons one after
            // another.
            let open = look.out(0, MOVE_MS);
            draw_summary(
                surface,
                r,
                look,
                DECISION,
                (ROW, COUNTS),
                None,
                1.0,
                false,
                &Open {
                    open,
                    reasons: &REASONS,
                    since: &|k| opening(t, k),
                    open_q: Some((OPEN_Q, opening(t, REASONS.len()))),
                },
            );
        }
        ShellPartStateV1::Running => {
            // Open while the reasons come: two have, the third is awaited.
            let n = 2;
            let since = |k: usize| t.filter(|_| k + 1 == n).filter(|t| *t < SHOW_MS);
            draw_summary(
                surface,
                r,
                look,
                DECISION,
                ("理由を書いています", "2 件目まで"),
                Some((look.clock_ms != 0).then_some(look.clock_ms)),
                0.0,
                false,
                &Open {
                    open: 1.0,
                    reasons: &REASONS[..n],
                    since: &since,
                    open_q: None,
                },
            );
        }
        ShellPartStateV1::Disabled => draw_summary(
            surface,
            r,
            look,
            DECISION,
            (ROW, "この答えには判断の記録がありません"),
            None,
            0.0,
            true,
            &Open {
                open: 0.0,
                reasons: &[],
                since: &|_| None,
                open_q: None,
            },
        ),
        _ => draw_summary(
            surface,
            r,
            look,
            DECISION,
            (ROW, COUNTS),
            None,
            if state == ShellPartStateV1::Hover {
                look.out(0, TOUCH_MS)
            } else {
                0.0
            },
            false,
            &Open {
                open: 0.0,
                reasons: &REASONS,
                since: &|_| None,
                open_q: None,
            },
        ),
    }
}

// ---- the sample to try: the reasons come, then the row opens and closes -------------------

/// When the sample's reasons have all come.
const END_MS: u64 = ARRIVALS[3];

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    if t < END_MS {
        let (n, _) = ai_answer::arrived(&ARRIVALS[..3], t);
        let since = |k: usize| {
            let s = t.saturating_sub(ARRIVALS[k]);
            (s < SHOW_MS).then_some(s)
        };
        let count = format::text(format_args!("{n} 件目まで"));
        draw_summary(
            surface,
            r,
            look,
            DECISION,
            ("理由を書いています", count.as_str()),
            Some((look.clock_ms != 0).then_some(look.clock_ms)),
            0.0,
            false,
            &Open {
                open: 1.0,
                reasons: &REASONS[..n],
                since: &since,
                open_q: None,
            },
        );
        return;
    }
    // All came: open, with what was not checked, until the row is pressed.
    let since = value_since(look);
    let k = eased(since, 0, MOVE_MS);
    let open = if look.value & 1 == 0 { k } else { 1.0 - k };
    let arrived_q = (moving && t - END_MS < SHOW_MS).then(|| t - END_MS);
    let opening_since = since.filter(|_| look.value & 1 == 0);
    draw_summary(
        surface,
        r,
        look,
        DECISION,
        (ROW, COUNTS),
        None,
        look.lit(0),
        false,
        &Open {
            open,
            reasons: &REASONS,
            since: &|k| opening(opening_since, k),
            open_q: Some((
                OPEN_Q,
                arrived_q.or_else(|| opening(opening_since, REASONS.len())),
            )),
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

/// How long opening takes, its last line come.
const OPEN_MS: u64 = STAGGER_MS * REASONS.len() as u64 + SHOW_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(END_MS + SHOW_MS) || look.value_within(OPEN_MS.max(MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(OPEN_MS.max(MOVE_MS)),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && (look.at_rest_now() || look.since_ms >= END_MS) {
        out.push(ShellRect {
            y: r.y + line_h(th) + scaled(th, 4),
            h: row_h(th),
            ..r
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    (now_ms.saturating_sub(tried.at_ms) >= END_MS).then(|| tried.valued(tried.value ^ 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "reasoning-summary",
    group: ShellPartGroupV1::Chat,
    name: "判断の要約",
    role: "エージェントの判断を 1 行で出し、押すと理由と確かめていないことが開く。理由は記録が届いた分だけ出す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: END_MS + SHOW_MS + OPEN_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
