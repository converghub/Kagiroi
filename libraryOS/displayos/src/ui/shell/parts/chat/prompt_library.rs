//! prompt-library（頼みのひな形）: requests the person sends often, kept
//! under a name, with the places to fill in marked in the accent
//! (〈プロセス〉). The template chosen is lit; used, it goes into the box
//! with its places to fill; the request being written can be kept as a new
//! template, which comes up at the end of the list. A name that is taken
//! is not kept again, and the foot says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer::coming;

/// A template: its name and its words, the places to fill between 〈 and 〉.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Template<'a> {
    pub name: &'a str,
    pub words: &'a str,
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 22)
}

fn foot_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// A template's words at `x` with their middle at `cy`, cut to `clip`: the
/// places to fill in the accent on a faint tile.
pub(in super::super) fn draw_template_words(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    words: &str,
    strength: f32,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let plain = th.text(11, kit::faded(ground, th.ink_faint, strength));
    let place = th.text(
        11,
        kit::faded(ground, paint::mix(accent, th.ink, 0.25), strength),
    );
    let mut at = x;
    let mut rest = words;
    while !rest.is_empty() {
        match rest.find('〈') {
            Some(open) => {
                at += kit::text_in(surface, clip, at, th.text_top(cy, 11), plain, &rest[..open]);
                let after = &rest[open..];
                let close = after
                    .find('〉')
                    .map_or(after.len(), |c| c + '〉'.len_utf8());
                let piece = &after[..close];
                let w = paint::measure(piece, place);
                let tile = kit::intersect(
                    ShellRect {
                        x: at,
                        y: cy - scaled(&th, 8),
                        w,
                        h: scaled(&th, 16),
                    },
                    clip,
                );
                if !tile.is_empty() {
                    paint::fill_round_rect(
                        surface,
                        tile,
                        scaled(&th, 3),
                        accent,
                        (26.0 * strength) as u8,
                    );
                }
                at += kit::text_in(surface, clip, at, th.text_top(cy, 11), place, piece);
                rest = &after[close..];
            }
            None => {
                let _ = kit::text_in(surface, clip, at, th.text_top(cy, 11), plain, rest);
                break;
            }
        }
    }
}

/// A template's row in `r`, chosen `chosen`, lit `lit`, coming in as
/// `coming` says.
fn draw_row(
    surface: &mut Surface<'_>,
    r: ShellRect,
    template: &Template<'_>,
    chosen: f32,
    lit: f32,
    held: bool,
    coming: (i32, f32),
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = coming;
    if strength <= 0.0 {
        return;
    }
    let r = ShellRect { y: r.y + dy, ..r };
    if chosen > 0.0 {
        paint::fill_round_rect(surface, r, scaled(&th, 5), accent, (28.0 * chosen) as u8);
        paint::fill_rect(
            surface,
            ShellRect {
                x: r.x,
                y: r.y + scaled(&th, 4),
                w: scaled(&th, 2),
                h: r.h - scaled(&th, 8),
            },
            kit::faded(ground, accent, chosen),
        );
    }
    if lit > 0.0 || held {
        let wash = if held {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let x = r.x + scaled(&th, 10);
    let name_cy = r.y + scaled(&th, 9);
    let _ = paint::text(
        surface,
        x,
        th.text_top(name_cy, 12),
        th.text(12, kit::faded(ground, th.ink, strength)).semibold(),
        template.name,
        r.w - scaled(&th, 16),
    );
    let clip = ShellRect {
        x,
        y: r.y,
        w: r.right() - scaled(&th, 6) - x,
        h: r.h,
    };
    draw_template_words(
        surface,
        clip,
        x,
        name_cy + scaled(&th, 14),
        template.words,
        strength,
        accent,
        ground,
    );
}

// ---- the sample: requests kept for the work on Kagiroi ------------------------------------

const TEMPLATES: [Template<'static>; 3] = [
    Template {
        name: "待機中の CPU を調べる",
        words: "〈プロセス〉が待機中に CPU を使う原因を調べて直して",
    },
    Template {
        name: "複製した VM で比べる",
        words: "〈候補〉を複製した VM で基準と 10 回ずつ比べて",
    },
    Template {
        name: "入れて確かめる",
        words: "pkg add 〈名前〉 して、動くか確かめて",
    },
];
const KEPT: Template<'static> = Template {
    name: "呼び出しの回数を数える",
    words: "〈プロセス〉の〈システムコール〉を直近 10 秒で数えて",
};

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + row_h(th) * (TEMPLATES.len() as i32 + 1) + foot_h(th),
    )
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, k: usize) -> ShellRect {
    ShellRect {
        y: r.y + head_h(th) + k as i32 * row_h(th),
        h: row_h(th),
        ..r
    }
}

fn buttons(th: &ShellThemeV1, r: ShellRect) -> [(ShellRect, &'static str); 2] {
    let h = scaled(th, 24);
    let y = r.bottom() - foot_h(th) / 2 - h / 2;
    let w1 = widgets::button_width(th, "今の頼みを登録");
    let w0 = widgets::button_width(th, "使う");
    let x1 = r.right() - w1 - scaled(th, 2);
    [
        (
            ShellRect {
                x: x1 - scaled(th, 6) - w0,
                y,
                w: w0,
                h,
            },
            "使う",
        ),
        (ShellRect { x: x1, y, w: w1, h }, "今の頼みを登録"),
    ]
}

/// What the sample shows.
struct Library<'a> {
    /// The row chosen, the one before and how far it moved.
    chosen: (usize, usize, f32),
    kept: Option<Option<u64>>,
    lit: [f32; 6],
    held: Option<usize>,
    foot: (&'a str, Rgb),
    foot_was: Option<(&'a str, f32)>,
    mark: Option<(kit::Mark, Option<u64>)>,
}

fn draw_library(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, lib: &Library<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    let count = 3 + usize::from(lib.kept.is_some());
    let head = super::super::super::format::text(format_args!("ひな形 {count} 件"));
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        head.as_str(),
        r.w,
    );
    let (now, was, t) = lib.chosen;
    let rows = TEMPLATES.len() + usize::from(lib.kept.is_some());
    for k in 0..rows {
        let template = TEMPLATES.get(k).copied().unwrap_or(KEPT);
        let chosen = match (was == k, now == k) {
            (false, true) => t,
            (true, false) => 1.0 - t,
            (_, on) => f32::from(u8::from(on)),
        };
        let arriving = if k == TEMPLATES.len() {
            coming(&th, lib.kept.flatten())
        } else {
            (0, 1.0)
        };
        draw_row(
            surface,
            row_rect(&th, r, k),
            &template,
            chosen,
            lib.lit[k],
            lib.held == Some(k),
            arriving,
            look.live,
            ground,
        );
    }
    let fcy = r.bottom() - foot_h(&th) / 2;
    let bs = buttons(&th, r);
    let mut fx = x;
    if let Some((mark, since)) = lib.mark {
        let size = scaled(&th, 11);
        kit::mark(
            surface,
            fx as f32,
            (fcy - size / 2) as f32,
            size as f32,
            mark,
            landed(since),
            if mark == kit::Mark::Check {
                th.ok
            } else {
                th.attention
            },
        );
        fx += size + scaled(&th, 6);
    }
    let clip = ShellRect {
        x: fx,
        y: fcy - scaled(&th, 10),
        w: (bs[0].0.x - scaled(&th, 6) - fx).max(0),
        h: scaled(&th, 20),
    };
    let (words, ink) = lib.foot;
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    kit::text_swap(
        surface,
        clip,
        fx,
        th.text_top(fcy, 11),
        lib.foot_was
            .filter(|(_, t)| *t < 1.0)
            .map(|(w, _)| (w, th.text(11, th.ink_faint))),
        (words, th.text(11, ink)),
        lib.foot_was.map_or(1.0, |(_, t)| t),
        travel,
        ground,
    );
    for (k, (b, words)) in bs.iter().enumerate() {
        widgets::button(
            surface,
            *b,
            words,
            if k == 0 {
                ButtonLevel::Primary
            } else {
                ButtonLevel::Normal
            },
            lib.lit[4 + k],
            lib.held == Some(4 + k),
        );
    }
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut lib = Library {
        chosen: (0, 0, 1.0),
        kept: None,
        lit: [0.0; 6],
        held: None,
        foot: ("", th.ink_faint),
        foot_was: None,
        mark: None,
    };
    match look.state {
        ShellPartStateV1::Hover => lib.lit[1] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            lib.held = Some(1);
            lib.chosen = (1, 0, look.out(0, MOVE_MS));
        }
        ShellPartStateV1::Done => {
            lib.kept = Some(t.filter(|t| *t < SHOW_MS));
            lib.foot = ("ひな形に登録しました", th.ink_soft);
            lib.foot_was = Some(("", look.out(0, MOVE_MS)));
            lib.mark = Some((kit::Mark::Check, t.filter(|t| *t < kit::MARK_MS)));
        }
        ShellPartStateV1::Failed => {
            lib.foot = ("同じ名前のひな形があります", th.attention);
            lib.foot_was = Some(("", look.out(0, MOVE_MS)));
            lib.mark = Some((kit::Mark::Cross, t.filter(|t| *t < kit::MARK_MS)));
        }
        _ => {}
    }
    draw_library(surface, r, look, &lib);
}

// ---- the sample to try: choose, use, keep ------------------------------------------------

/// The sample's value: the row chosen (two bits), the request was kept,
/// what the last press came to (two bits: none, used, kept, refused).
const KEPT_BIT: u16 = 4;
const SAID: u16 = 3 << 3;

fn said_of(v: u16) -> u16 {
    (v & SAID) >> 3
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let t = eased(since, 0, MOVE_MS);
    let kept_now = v & KEPT_BIT != 0;
    let kept_was = was & KEPT_BIT != 0;
    let words = |s: u16| match s {
        1 => "入力欄に入れました。〈〉を埋めて送ります",
        2 => "ひな形に登録しました",
        3 => "同じ名前のひな形があります",
        _ => "",
    };
    let s = said_of(v);
    let lit = core::array::from_fn(|k| match k {
        0..=3 => look.lit(k as u8),
        _ => look.lit(k as u8 - 4 + rows_of(v) as u8),
    });
    let held = look.touch.and_then(|(at, touch)| {
        (touch == Touch::Pressed).then(|| {
            let at = usize::from(at);
            if at < rows_of(v) {
                at
            } else {
                4 + at - rows_of(v)
            }
        })
    });
    draw_library(
        surface,
        r,
        look,
        &Library {
            chosen: (usize::from(v & 3), usize::from(was & 3), t),
            kept: kept_now.then(|| since.filter(|_| !kept_was).filter(|s| *s < SHOW_MS)),
            lit,
            held,
            foot: (words(s), if s == 3 { th.attention } else { th.ink_soft }),
            foot_was: since.map(|_| (words(said_of(was)), t)),
            mark: match s {
                1 | 2 => Some((kit::Mark::Check, since)),
                3 => Some((kit::Mark::Cross, since)),
                _ => None,
            },
        },
    );
}

/// How many rows the sample has with value `v`.
fn rows_of(v: u16) -> usize {
    TEMPLATES.len() + usize::from(v & KEPT_BIT != 0)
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

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(MOVE_MS),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS))
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for k in 0..rows_of(look.value) {
            out.push(row_rect(th, r, k));
        }
        for (b, _) in buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let rows = rows_of(v) as u8;
    let next = match control {
        k if k < rows => (v & !(3 | SAID)) | u16::from(k),
        k if k == rows => (v & !SAID) | (1 << 3),
        k if k == rows + 1 && v & KEPT_BIT == 0 => (v & !SAID) | KEPT_BIT | (2 << 3),
        k if k == rows + 1 => (v & !SAID) | (3 << 3),
        _ => return None,
    };
    // Pressed again, the same words come again.
    Some(ShellPartsTryV1 {
        was: if next == v { v & !SAID } else { v },
        value: next,
        changed_ms: now_ms,
        ..*tried
    })
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "prompt-library",
    group: ShellPartGroupV1::Chat,
    name: "頼みのひな形",
    role: "よく使う頼みを名前を付けて残し、埋める所（〈プロセス〉など）を示す。選んで入力欄に入れ、今の頼みを登録する",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
