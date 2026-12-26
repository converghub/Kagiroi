//! inline-diff（行の差分）: a candidate change to one file, line by line:
//! the lines taken out under a minus and the lines added under a plus, the
//! words that changed inside a line washed a little stronger. When the
//! change goes in, the lines taken out fold away and the added ones lose
//! their wash, leaving the file as it is now; when it is taken back, the
//! added lines fold away instead. A sign and a wash tell the lines apart,
//! never the color alone.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Sign};

/// One line of a change: its number in the file (the old file's for a line
/// taken out), its sign, its words, and the bytes of its words that
/// changed, if any.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Line<'a> {
    pub no: u32,
    pub sign: Sign,
    pub words: &'a str,
    pub changed: Option<(usize, usize)>,
}

/// How far the change is put in (`Applied`) or taken back (`Reverted`):
/// 0.0 shows the change, 1.0 the file after it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Fold {
    Applied(f32),
    Reverted(f32),
}

impl Fold {
    /// How high a line of `sign` stands (0.0 to 1.0) and how strong its
    /// wash is.
    fn of(self, sign: Sign) -> (f32, f32) {
        match (self, sign) {
            (_, Sign::Same) => (1.0, 0.0),
            (Self::Applied(t), Sign::Removed) | (Self::Reverted(t), Sign::Added) => {
                (1.0 - t, 1.0 - t)
            }
            (Self::Applied(t), Sign::Added) | (Self::Reverted(t), Sign::Removed) => (1.0, 1.0 - t),
        }
    }
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 16)
}

/// How high the head of the sample is: room for a small button.
fn top_h(th: &ShellThemeV1) -> i32 {
    common::button_h(th) + scaled(th, 3)
}

/// The lines of a change in `r`, folded as `fold` says, the words faded
/// `strength` of the way in from `ground`; `lit` washes one line.
pub(in super::super) fn draw_lines(
    surface: &mut Surface<'_>,
    r: ShellRect,
    lines: &[Line<'_>],
    fold: Fold,
    strength: f32,
    lit: Option<(usize, f32)>,
    ground: paint::Rgb,
) {
    let th = surface.th;
    let rh = row_h(&th) as f32;
    let gutter = scaled(&th, 30);
    let sign_x = r.x + gutter + scaled(&th, 6);
    let code_x = sign_x + scaled(&th, 12);
    let mut y = r.y as f32;
    for (at, line) in lines.iter().enumerate() {
        let (stand, wash) = fold.of(line.sign);
        let h = libm::roundf(rh * stand) as i32;
        if h <= 0 {
            continue;
        }
        let row = ShellRect {
            x: r.x,
            y: libm::roundf(y) as i32,
            w: r.w,
            h,
        };
        y += rh * stand;
        // The wash of a line added or taken out, and of the words that
        // changed in it.
        let color = line.sign.color(&th);
        if line.sign != Sign::Same && wash > 0.0 {
            paint::blend_rect(surface, row, color, (24.0 * wash * strength) as u8);
        }
        if let Some((_, lit_t)) = lit.filter(|(l, _)| *l == at) {
            common::row_wash(surface, row, lit_t, false);
        }
        kit::inside(surface, row, |surface, row| {
            // Each line keeps its own height while it folds: the words
            // stay where they were and the fold cuts them.
            let full = ShellRect {
                h: rh as i32,
                y: row.y - (rh as i32 - row.h) / 2,
                ..row
            };
            let cy = full.y + full.h / 2;
            let top = th.text_top(cy, 11);
            let no = super::super::super::format::text(format_args!("{}", line.no));
            let _ = common::text_fit_right(
                surface,
                full.x + gutter,
                top,
                common::mono(&th, 11, kit::faded(ground, th.ink_dim, strength)),
                no.as_str(),
                gutter,
            );
            common::sign(
                surface,
                (sign_x + scaled(&th, 3)) as f32,
                cy as f32,
                scaled(&th, 7) as f32,
                line.sign,
                strength * (0.5 + 0.5 * wash),
            );
            let ink = kit::faded(
                ground,
                if line.sign == Sign::Same {
                    th.ink_soft
                } else {
                    th.ink
                },
                strength,
            );
            let style = common::mono(&th, 11, ink);
            if let Some((a, b)) = line.changed.filter(|_| wash > 0.0) {
                let x0 = code_x + paint::measure(&line.words[..a], style);
                let w = paint::measure(&line.words[a..b], style);
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: x0 - 1,
                        y: full.y + 1,
                        w: w + 2,
                        h: full.h - 2,
                    },
                    2,
                    color,
                    (52.0 * wash * strength) as u8,
                );
            }
            let _ = common::text_fit(
                surface,
                code_x,
                top,
                style,
                line.words,
                full.right() - code_x - scaled(&th, 4),
            );
        });
    }
}

// ---- the sample -------------------------------------------------------------------

const PATH: &str = "displayos/src/runtime/net/accept.rs";

/// The change of candidate 9c41e0: wait for a connection instead of
/// asking again and again.
const LINES: [Line<'static>; 6] = [
    Line {
        no: 41,
        sign: Sign::Same,
        words: "loop {",
        changed: None,
    },
    Line {
        no: 42,
        sign: Sign::Removed,
        words: "    let fd = accept4(listen, SOCK_NONBLOCK)?;",
        changed: Some((29, 42)),
    },
    Line {
        no: 43,
        sign: Sign::Removed,
        words: "    if fd.is_again() { continue; }",
        changed: None,
    },
    Line {
        no: 42,
        sign: Sign::Added,
        words: "    wait_readable(listen)?;",
        changed: None,
    },
    Line {
        no: 43,
        sign: Sign::Added,
        words: "    let fd = accept4(listen, 0)?;",
        changed: Some((29, 30)),
    },
    Line {
        no: 44,
        sign: Sign::Same,
        words: "    serve(fd);",
        changed: None,
    },
];

const SHOW: &str = "入れた後を見る";
const BACK: &str = "差分に戻す";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        top_h(th) + row_h(th) * LINES.len() as i32 + scaled(th, 2),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Option<Tag<'static>> {
    let t = |words, color, mark| Some(Tag { words, color, mark });
    match state {
        ShellPartStateV1::Done => t("入れた", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("戻した", th.ink_soft, None),
        ShellPartStateV1::Disabled => t("古い差分", th.ink_faint, None),
        _ => None,
    }
}

fn toggle_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    let words = if look.value == 1 { BACK } else { SHOW };
    common::button_at(th, r.right(), r.y, words)
}

/// How the sample's change is folded in `look`.
fn fold(look: &PartLook) -> Fold {
    if look.trying {
        let to = f32::from(look.value.min(1));
        let from = common::was(look).map_or(to, |w| f32::from(w.min(1)));
        return Fold::Applied(from + (to - from) * look.value_out(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Done => Fold::Applied(look.out(0, SHOW_MS)),
        ShellPartStateV1::Failed => Fold::Reverted(look.out(0, SHOW_MS)),
        _ => Fold::Applied(0.0),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let disabled = look.state == ShellPartStateV1::Disabled;
    let strength = if disabled { 0.5 } else { 1.0 };
    let cy = r.y + common::button_h(&th) / 2;
    // The head: the file, how many lines, and the tag or the button.
    let now = tag(&th, look.state);
    let right_w = if look.trying {
        toggle_rect(&th, r, look).w
    } else {
        now.as_ref().map_or(0, |t| common::tag_w(&th, t))
    };
    let counts_w = common::counts_w(&th, 11, 2, 2);
    let gap = scaled(&th, 10);
    let counts_x = r.right() - right_w - if right_w > 0 { gap } else { 0 } - counts_w;
    let _ = common::text_fit(
        surface,
        r.x,
        th.text_top(cy, 11),
        common::mono(&th, 11, kit::faded(look.ground, th.ink_soft, strength)),
        PATH,
        counts_x - gap - r.x,
    );
    let _ = common::counts(surface, counts_x, th.text_top(cy, 11), 11, 2, 2);
    if look.trying {
        let b = toggle_rect(&th, r, look);
        let words = if look.value == 1 { BACK } else { SHOW };
        common::button(surface, b, look, 0, words, ButtonLevel::Normal);
    } else if let Some(now) = now {
        let before = look.from.and_then(|from| tag(&th, from));
        common::head_tag(surface, r, cy, look, &now, before.as_ref());
    }
    let lines = ShellRect {
        x: r.x,
        y: r.y + top_h(&th),
        w: r.w,
        h: r.h - top_h(&th),
    };
    let lit =
        (look.state == ShellPartStateV1::Hover && !look.trying).then(|| (2, look.out(0, TOUCH_MS)));
    draw_lines(
        surface,
        lines,
        &LINES,
        fold(look),
        strength,
        lit,
        look.ground,
    );
    if disabled {
        let note = "候補が 9c41e1 に替わりました";
        let style = th.text(11, th.ink_soft);
        let w = paint::measure(note, style) + scaled(&th, 16);
        let b = ShellRect {
            x: r.right() - w,
            y: r.bottom() - scaled(&th, 22),
            w,
            h: scaled(&th, 20),
        };
        paint::fill_round_rect(surface, b, scaled(&th, 5), th.card, 240);
        paint::stroke_round_rect(surface, b, scaled(&th, 5), th.line, th.line_alpha.max(40));
        let _ = common::text_fit(
            surface,
            b.x + scaled(&th, 8),
            th.text_top(b.y + b.h / 2, 11),
            style,
            note,
            w - scaled(&th, 16),
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(SHOW_MS.max(MOVE_MS).max(kit::MARK_MS))
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(toggle_rect(th, r, look));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued(1 - tried.value.min(1), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "inline-diff",
    group: ShellPartGroupV1::Decisions,
    name: "行の差分",
    role: "候補の変更を、消した行（−）と足した行（＋）で示し、行の中で変わった語を強く洗う。入れると消した行がたたまれ、戻すと足した行がたたまれる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
