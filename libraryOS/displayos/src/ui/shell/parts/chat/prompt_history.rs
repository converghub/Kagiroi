//! prompt-history（頼みの履歴）: the requests the person sent before,
//! newest first, each with when it went and what came of it — put in,
//! failed in the copied VM, or stopped. The row chosen is marked by the
//! band that moves on a spring; pressed, its words go back into the box
//! to be sent again or changed, and the foot says so with a check. With no
//! request yet it says so and how to send one.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, SHOW_MS, SPRING_REST_PX, SPRING_REST_PX_PER_S, SWAP_PX, TOUCH_MS,
};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::base::text_field::{eased, landed, value_since};
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::ai_answer;
use super::model_picker::{band_at, draw_band};

/// What came of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Came {
    /// Its change was put in.
    Put,
    /// It failed a check.
    Failed,
    /// The person stopped it.
    Stopped,
}

/// A request sent before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Sent<'a> {
    pub words: &'a str,
    pub when: &'a str,
    pub came: Came,
    pub note: &'a str,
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

/// A request's row in `r`.
pub(in super::super) fn draw_sent(
    surface: &mut Surface<'_>,
    r: ShellRect,
    sent: &Sent<'_>,
    lit: f32,
    held: bool,
    dim: bool,
    ground: Rgb,
) {
    let th = surface.th;
    if (lit > 0.0 || held) && !dim {
        let wash = if held {
            Touch::Pressed.wash()
        } else {
            (f32::from(Touch::Hover.wash()) * lit) as u8
        };
        paint::fill_round_rect(surface, r, scaled(&th, 5), th.line, wash);
    }
    let x = r.x + scaled(&th, 10);
    let w = r.w - scaled(&th, 16);
    let top_cy = r.y + scaled(&th, 10);
    let style = th.text(12, if dim { th.ink_dim } else { th.ink });
    let shown = ai_answer::fit(sent.words, style, w);
    let _ = paint::text(surface, x, th.text_top(top_cy, 12), style, &shown, w);
    let cy = top_cy + scaled(&th, 14);
    let size = scaled(&th, 9);
    let (mark, color) = match sent.came {
        Came::Put => (Some(kit::Mark::Check), th.ok),
        Came::Failed => (Some(kit::Mark::Cross), th.attention),
        Came::Stopped => (None, th.ink_faint),
    };
    let mut nx = x;
    if let Some(mark) = mark {
        kit::mark(
            surface,
            x as f32,
            (cy - size / 2) as f32,
            size as f32,
            mark,
            1.0,
            if dim { th.ink_dim } else { color },
        );
        nx += size + scaled(&th, 4);
    }
    let note_style = th.text(11, if dim { th.ink_dim } else { th.ink_faint });
    let when_w = paint::text(surface, nx, th.text_top(cy, 11), note_style, sent.when, w);
    let _ = paint::text(
        surface,
        nx + when_w + scaled(&th, 8),
        th.text_top(cy, 11),
        th.text(
            11,
            kit::faded(ground, if dim { th.ink_dim } else { color }, 0.9),
        ),
        sent.note,
        (x + w - nx - when_w - scaled(&th, 8)).max(0),
    );
}

// ---- the sample: what was asked of Claude Code this week ---------------------------------

const SENT: [Sent<'static>; 4] = [
    Sent {
        words: "待機中に displayos が CPU を使っている。原因を調べて直して",
        when: "今日 12:04",
        came: Came::Put,
        note: "入れた（世代 43）",
    },
    Sent {
        words: "Ctrl+R の検索の文字が出ない件を調べて",
        when: "昨日 21:40",
        came: Came::Put,
        note: "入れた（世代 42）",
    },
    Sent {
        words: "TLB の全消去を減らす案を、複製した VM で比べて",
        when: "昨日 02:10",
        came: Came::Failed,
        note: "不合格（10 回のうち 1 回届かない）",
    },
    Sent {
        words: "pkg add ripgrep して rg が動くか確かめて",
        when: "12-06",
        came: Came::Stopped,
        note: "途中で止めた",
    },
];
/// The pixels a row is drawn as at the look's normal text size.
const ROW_PX: f32 = 30.0;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + row_h(th) * SENT.len() as i32 + foot_h(th),
    )
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, k: usize) -> ShellRect {
    ShellRect {
        y: r.y + head_h(th) + k as i32 * row_h(th),
        h: row_h(th),
        ..r
    }
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let w = widgets::button_width(th, "入力欄に戻す");
    let h = scaled(th, 24);
    ShellRect {
        x: r.right() - w - scaled(th, 2),
        y: r.bottom() - foot_h(th) / 2 - h / 2,
        w,
        h,
    }
}

/// What the sample shows.
struct List<'a> {
    band: Option<f32>,
    lit: [f32; 4],
    held: Option<usize>,
    /// What the foot says, before what, how far changed, and the mark that
    /// lands (since when).
    foot: (&'a str, Rgb),
    foot_was: Option<(&'a str, f32)>,
    landing: Option<Option<u64>>,
    button: Option<(f32, bool)>,
    dim: bool,
}

fn draw_list(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook, list: &List<'_>) {
    let th = surface.th;
    let ground = look.ground;
    let cy = r.y + head_h(&th) / 2;
    let x = r.x + scaled(&th, 4);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 11),
        th.text(11, th.ink_faint),
        "前に頼んだこと · 新しい順",
        r.w - scaled(&th, 8),
    );
    let rows = ShellRect {
        y: r.y + head_h(&th),
        h: row_h(&th) * SENT.len() as i32,
        ..r
    };
    if let Some(band) = list.band {
        kit::inside(surface, rows, |surface, at| {
            draw_band(
                surface,
                ShellRect {
                    x: at.x,
                    y: at.y,
                    ..rows
                },
                row_h(&th),
                band,
                look.live,
            );
        });
    }
    for (k, sent) in SENT.iter().enumerate() {
        draw_sent(
            surface,
            row_rect(&th, r, k),
            sent,
            list.lit[k],
            list.held == Some(k),
            list.dim,
            ground,
        );
    }
    // The foot: what came of the last press, and the button.
    let fcy = r.bottom() - foot_h(&th) / 2;
    let mut fx = x;
    if let Some(since) = list.landing {
        let size = scaled(&th, 11);
        kit::mark(
            surface,
            fx as f32,
            (fcy - size / 2) as f32,
            size as f32,
            kit::Mark::Check,
            landed(since),
            th.ok,
        );
        fx += size + scaled(&th, 6);
    }
    let right = list
        .button
        .map_or(r.right(), |_| button_rect(&th, r).x - scaled(&th, 8));
    let clip = ShellRect {
        x: fx,
        y: fcy - scaled(&th, 10),
        w: (right - fx).max(0),
        h: scaled(&th, 20),
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.7;
    let (words, ink) = list.foot;
    kit::text_swap(
        surface,
        clip,
        fx,
        th.text_top(fcy, 11),
        list.foot_was
            .filter(|(_, t)| *t < 1.0)
            .map(|(w, _)| (w, th.text(11, th.ink_faint))),
        (words, th.text(11, ink)),
        list.foot_was.map_or(1.0, |(_, t)| t),
        travel,
        ground,
    );
    if let Some((lit, held)) = list.button {
        widgets::button(
            surface,
            button_rect(&th, r),
            "入力欄に戻す",
            ButtonLevel::Normal,
            lit,
            held,
        );
    }
}

const HINT: &str = "選んで戻すと、送り直せます";

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let mut list = List {
        band: Some(0.0),
        lit: [0.0; 4],
        held: None,
        foot: (HINT, th.ink_faint),
        foot_was: None,
        landing: None,
        button: Some((0.0, false)),
        dim: false,
    };
    match look.state {
        ShellPartStateV1::Hover => list.lit[2] = look.out(0, TOUCH_MS),
        ShellPartStateV1::Pressed => {
            list.held = Some(2);
            list.band = Some(match t {
                Some(t) => band_at(
                    &Spring {
                        from: 0.0,
                        speed: 0.0,
                        to: 2.0,
                        at_ms: 0,
                    },
                    t,
                    ROW_PX,
                ),
                None => 2.0,
            });
        }
        ShellPartStateV1::Done => {
            list.band = Some(2.0);
            list.foot = ("入力欄に戻しました", th.ink_soft);
            list.foot_was = Some((HINT, look.out(0, MOVE_MS)));
            list.landing = Some(t.filter(|t| *t < kit::MARK_MS));
        }
        ShellPartStateV1::Disabled => {
            list.dim = true;
            list.band = None;
            list.button = None;
            list.foot = ("まだ頼んだことはありません（見本は前の週）", th.ink_dim);
        }
        _ => {}
    }
    draw_list(surface, r, look, &list);
}

// ---- the sample to try: choose a row, put it back into the box ------------------------------

/// The sample's value: the row chosen (two bits), and that it went back
/// into the box.
const BACK: u16 = 4;

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = value_since(look);
    let (v, was) = (look.value, look.was);
    let band = if look.clock_ms == 0 {
        f32::from(v & 3)
    } else {
        band_at(&look.spring, look.clock_ms, ROW_PX)
    };
    let back = v & BACK != 0;
    let went = back && (was & BACK == 0 || since.is_some_and(|s| s < kit::MARK_MS));
    let lit = core::array::from_fn(|k| look.lit(k as u8));
    let held = look
        .touch
        .and_then(|(at, touch)| (touch == Touch::Pressed).then_some(usize::from(at)));
    draw_list(
        surface,
        r,
        look,
        &List {
            band: Some(band),
            lit,
            held: held.filter(|at| *at < SENT.len()),
            foot: if back {
                ("入力欄に戻しました", th.ink_soft)
            } else {
                (HINT, th.ink_faint)
            },
            foot_was: (back != (was & BACK != 0)).then(|| {
                (
                    if back {
                        HINT
                    } else {
                        "入力欄に戻しました"
                    },
                    eased(since, 0, MOVE_MS),
                )
            }),
            landing: back.then(|| since.filter(|_| went)),
            button: Some((look.lit(SENT.len() as u8), held == Some(SENT.len()))),
            dim: false,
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

/// When the band sent two rows down at rest comes to rest.
fn settle_ms() -> u64 {
    Spring {
        from: 0.0,
        speed: 0.0,
        to: 2.0,
        at_ms: 0,
    }
    .rest_ms(
        SPRING,
        SPRING_REST_PX / ROW_PX,
        SPRING_REST_PX_PER_S / ROW_PX,
        4_000,
    )
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let springing =
            look.clock_ms != 0 && look.clock_ms < kit::spring_rest_ms(&look.spring, ROW_PX);
        return springing || look.value_within(MOVE_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(settle_ms()),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for k in 0..SENT.len() {
            out.push(row_rect(th, r, k));
        }
        out.push(button_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    match usize::from(control) {
        k if k < SENT.len() => {
            if u16::from(control) == v & 3 && v & BACK == 0 {
                return None;
            }
            let spring = tried.spring().retarget(SPRING, k as f32, now_ms);
            Some(tried.valued(u16::from(control), now_ms).with_spring(spring))
        }
        k if k == SENT.len() => Some(ShellPartsTryV1 {
            was: v & !BACK,
            value: v | BACK,
            changed_ms: now_ms,
            ..*tried
        }),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "prompt-history",
    group: ShellPartGroupV1::Chat,
    name: "頼みの履歴",
    role: "前に頼んだことを、送った時と結果（入れた・不合格・止めた）とともに新しい順に並べ、選んで入力欄に戻す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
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
