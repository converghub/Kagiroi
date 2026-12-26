//! fallback-chain（代わりの順）: where the system goes when what it tries
//! does not work, in order: the new version, then the version before, then
//! the generation before. The one in use is underlined. Trying the new
//! version turns a ring on it; if it does not answer in time it is crossed
//! out, the arrow to the version before draws itself and the underline
//! goes back along it. The sample is the swap supervisor's record of
//! 2026-12-08: 3.0.0 gave no sign of health within 20 seconds and was
//! taken back to 2.0.0.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One place to go: what it is and its note.
const CHAIN: [(&str, &str); 3] = [
    ("新しい版 3.0.0", "試用 20 秒"),
    ("前の版 2.0.0", "入れ替え前の途中結果"),
    ("前の世代 41", "再起動はしない"),
];
/// How long the sample's trial takes before it is taken back.
const TRIAL_MS: u64 = 1_400;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 104))
}

fn nodes(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let w = scaled(th, 100);
    let gap = (r.w - w * 3) / 2;
    let y = r.y + common::head_h(th) + scaled(th, 6);
    core::array::from_fn(|at| ShellRect {
        x: r.x + (w + gap) * at as i32,
        y,
        w,
        h: scaled(th, 24),
    })
}

/// How the new version stands, which is in use, which was before, and how
/// far the arrow back has drawn.
fn stands(look: &PartLook) -> (Stand, usize, usize, f32) {
    match look.state {
        ShellPartStateV1::Running => (Stand::At, 0, 1, 0.0),
        ShellPartStateV1::Done => (Stand::Ok, 0, 0, 0.0),
        ShellPartStateV1::Failed => (Stand::Wrong, 1, 0, look.out(0, SHOW_MS)),
        _ => (Stand::Ahead, 1, 1, 0.0),
    }
}

fn button_rect(th: &ShellThemeV1, r: ShellRect, words: &str) -> ShellRect {
    let w = widgets::button_width(th, words);
    ShellRect {
        x: r.right() - w,
        y: r.bottom() - common::button_h(th),
        w,
        h: common::button_h(th),
    }
}

fn words_of(state: ShellPartStateV1) -> &'static str {
    match state {
        ShellPartStateV1::Idle => "新しい版を試す",
        _ => "もう一度",
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let _ = common::head(surface, r, "だめなら戻る先", Some("live-swap-panel"), 0);
    let n = nodes(&th, r);
    let (first, using, was, back) = stands(look);
    let (lc, la) = common::rest_line(&th);
    // The arrows between them, left to right: where it goes when the one
    // before does not work.
    for at in 0..2 {
        let a = common::side(n[at], true);
        let b = common::side(n[at + 1], false);
        let (a, b) = ((a.0 + 4.0, a.1), (b.0 - 4.0, b.1));
        paint::line(surface, a, b, 1.2, lc, la);
        common::arrow_head(
            surface,
            b,
            (1.0, 0.0),
            scaled(&th, 5) as f32,
            lc,
            la.saturating_mul(2),
        );
        if at == 0 && back > 0.0 {
            common::line_part(surface, a, b, back, 2.2, th.attention, 230);
            if back >= 1.0 {
                common::arrow_head(
                    surface,
                    b,
                    (1.0, 0.0),
                    scaled(&th, 6) as f32,
                    th.attention,
                    230,
                );
            }
        }
    }
    for (at, (name, note)) in CHAIN.iter().enumerate() {
        let node = n[at];
        let stand = if at == 0 { first } else { Stand::Ahead };
        let (edge, wash) = match stand {
            Stand::Wrong => ((th.attention, 160), 0),
            Stand::Ok => ((th.ok, 170), 0),
            Stand::At => ((look.live, 200), 18),
            _ if at == using => ((th.ink_faint, 170), 0),
            _ => (common::rest_line(&th), 0),
        };
        let ink = if stand == Stand::Wrong {
            th.ink_faint
        } else {
            th.ink
        };
        common::node(surface, node, name, ink, edge, wash);
        if at == 0 && stand != Stand::Ahead {
            let size = scaled(&th, 10) as f32;
            paint::fill_circle(
                surface,
                node.right() as f32,
                node.y as f32,
                size * 0.7,
                look.ground,
                255,
            );
            common::stand_mark(
                surface,
                node.right() as f32,
                node.y as f32,
                size,
                stand,
                look,
                kit::mark_drawn(look),
            );
        }
        let _ = common::text_mid(
            surface,
            node.x,
            th.text_top(node.bottom() + scaled(&th, 9), 11),
            th.text(11, th.ink_faint),
            note,
            node.w,
        );
    }
    // The underline of the one in use, gliding from the one before.
    let t = look.out(0, SHOW_MS);
    let from = n[was];
    let to = n[using];
    let x = from.x as f32 + (to.x - from.x) as f32 * t;
    let uy = n[0].bottom() + scaled(&th, 18);
    paint::fill_round_rect(
        surface,
        ShellRect {
            x: libm::roundf(x) as i32,
            y: uy,
            w: to.w,
            h: 2,
        },
        1,
        look.live,
        230,
    );
    let label_style = th.text(11, look.live);
    let _ = paint::text(
        surface,
        libm::roundf(x) as i32,
        th.text_top(uy + scaled(&th, 9), 11),
        label_style,
        "使用中",
        to.w,
    );
    // What happened.
    let ly = r.bottom() - scaled(&th, 9);
    let says = match look.state {
        ShellPartStateV1::Running => "3.0.0 を試用中。20 秒のうちに正常を知らせなければ戻す",
        ShellPartStateV1::Done => "3.0.0 が正常を知らせた。入れた",
        ShellPartStateV1::Failed => "3.0.0 は 20 秒応答せず 2.0.0 に戻した（20,272 ms）",
        _ => "新しい版がだめなら、前の版、前の世代の順に戻る",
    };
    let lx = r.x;
    let room = if look.trying && look.state != ShellPartStateV1::Running {
        button_rect(&th, r, words_of(look.state)).x - lx - scaled(&th, 8)
    } else {
        r.right() - lx
    };
    let _ = common::text_fit(
        surface,
        lx,
        th.text_top(ly, 11),
        th.text(
            11,
            if look.state == ShellPartStateV1::Failed {
                th.ink
            } else {
                th.ink_soft
            },
        ),
        says,
        room,
    );
    if look.trying && look.state != ShellPartStateV1::Running {
        let words = words_of(look.state);
        common::button(
            surface,
            button_rect(&th, r, words),
            look,
            0,
            words,
            ButtonLevel::Normal,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(SHOW_MS.max(MOVE_MS).max(kit::MARK_MS))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    // As the record went: the trial ends in being taken back.
    common::ending_look(tried, now_ms, TRIAL_MS, true)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state != ShellPartStateV1::Running {
        out.push(button_rect(th, r, words_of(look.state)));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    match look.state {
        ShellPartStateV1::Idle => Some(tried.going(ShellPartStateV1::Running, now_ms)),
        ShellPartStateV1::Running => None,
        _ => Some(ShellPartsTryV1::start(tried.part, now_ms)),
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "fallback-chain",
    group: ShellPartGroupV1::Decisions,
    name: "代わりの順",
    role: "だめなときに戻る先を順に並べる（新しい版 → 前の版 → 前の世代）。試用中は輪が回り、応答がなければバツの印になって前の版への矢印が引かれ、使用中の下線が戻る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
