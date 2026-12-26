//! agent-recap（作業のまとめ）: what a night's runs came to, for the
//! morning: how many measures were taken, how many candidates were made,
//! how many passed on the cloned VM and how many did not, and then what was
//! done, what was changed and what was checked, a section each. While the
//! night still runs, the numbers roll on as results come in; at the end
//! the tag lands its mark. A section opens to say more.

use super::super::super::format;
use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS, TICKER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::badge::{self, Tag};
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{button, row_wash, text_fit, touch};

/// The numbers of the night: name, the value at the end, the value while
/// the night still ran.
const NUMBERS: [(&str, u32, u32); 4] = [
    ("自動で入れた", 1, 1),
    ("自動で戻した", 1, 0),
    ("確認待ち", 2, 1),
    ("断った", 1, 1),
];

/// The sections: their name and what they say. The swaps are the live-swap
/// supervisor's record (`seq` 11 and 15); the verdicts are the package
/// service's.
const SECTIONS: [(&str, [&str; 2]); 3] = [
    (
        "自動で入れたもの",
        [
            "パネル 1.0.0 → 2.0.0（6 つの条件を満たした · seq 11）",
            "パネル 3.0.0 は試用で応答せず、2.0.0 に戻した（seq 15）",
        ],
    ),
    (
        "確認が要るもの",
        [
            "fork のページの複製 · 範囲の外: カーネルの変更",
            "ripgrep の取得 · 範囲の外: 新しい出どころ",
        ],
    ),
    (
        "断ったもの",
        [
            "署名の合わない取得 1 件 · pkgd が断った",
            "使っている Kagiroi は変えていない",
        ],
    ),
];
/// The first line of the first section once the person took it back.
const TAKEN_BACK: &str = "パネル 2.0.0 → 1.0.0 に戻した（本人が戻した）";

/// In the sample's value: the section open (0: none), and whether the
/// person took back what went in by itself.
const OPEN: u16 = 0b11;
const BACK: u16 = 0x10;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 430), scaled(th, 224))
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    match state {
        ShellPartStateV1::Running => Tag {
            words: "まとめ中",
            color: th.brand_low,
            mark: None,
        },
        ShellPartStateV1::Failed => Tag {
            words: "途中で止まった",
            color: th.attention,
            mark: Some(kit::Mark::Cross),
        },
        _ => Tag {
            words: "終わった",
            color: th.ok,
            mark: Some(kit::Mark::Check),
        },
    }
}

/// The number `at` in `state`, and the one it rolled from.
fn number(state: ShellPartStateV1, at: usize) -> (u32, u32) {
    let (_, end, running) = NUMBERS[at];
    match state {
        // While the night runs, the latest result has just come in.
        ShellPartStateV1::Running => (
            running,
            running.saturating_sub(u32::from(at == 1 || at == 2)),
        ),
        ShellPartStateV1::Failed => (running, running),
        ShellPartStateV1::Done => (end, running),
        _ => (end, end),
    }
}

/// Which section is open, and which was.
fn open(look: &PartLook) -> (Option<usize>, Option<usize>) {
    let of = |v: u16| (v & OPEN > 0).then(|| usize::from(v & OPEN) - 1);
    if look.trying {
        if look.value_since_ms == REST {
            return (Some(0), Some(0));
        }
        return (of(look.value), of(look.was));
    }
    (Some(0), Some(0))
}

struct Geometry {
    sections_y: i32,
    head_h: i32,
    line_h: i32,
}

fn geometry(th: &ShellThemeV1, r: ShellRect) -> Geometry {
    Geometry {
        sections_y: r.y + scaled(th, 104),
        head_h: scaled(th, 26),
        line_h: scaled(th, 17),
    }
}

/// How far section `at` is open.
fn open_t(look: &PartLook, at: usize) -> f32 {
    let (now, was) = open(look);
    let t = if look.trying {
        look.value_out(MOVE_MS)
    } else {
        1.0
    };
    match (now == Some(at), was == Some(at)) {
        (true, true) => 1.0,
        (true, false) => t,
        (false, true) => 1.0 - t,
        _ => 0.0,
    }
}

fn section_rects(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> [ShellRect; 3] {
    let g = geometry(th, r);
    let pad = scaled(th, 12);
    let mut y = g.sections_y;
    core::array::from_fn(|at| {
        let h = g.head_h + libm::roundf(g.line_h as f32 * 2.0 * open_t(look, at)) as i32;
        let out = ShellRect {
            x: r.x + pad / 2,
            y,
            w: r.w - pad,
            h,
        };
        y += h;
        out
    })
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let pad = scaled(&th, 12);
    let state = if look.trying {
        ShellPartStateV1::Done
    } else {
        look.state
    };
    let g = geometry(&th, r);
    super::super::super::widgets::card(surface, r);
    // The head.
    let head_cy = r.y + pad + scaled(&th, 8);
    let now = tag(&th, state);
    let before = look
        .from
        .filter(|_| !look.trying)
        .map(|from| tag(&th, from));
    let tag_w = badge::width(&th, &now);
    let _ = text_fit(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, th.ink).semibold(),
        "夜間の結果 · 12 月 8 日 22:30〜06:00",
        r.w - pad * 3 - tag_w,
    );
    badge::draw_tag(
        surface,
        r.right() - pad,
        head_cy,
        &now,
        before.as_ref().filter(|b| b.words != now.words),
        look.out(0, MOVE_MS),
        // Only the end of the night draws its mark anew.
        if matches!(
            look.state,
            ShellPartStateV1::Done | ShellPartStateV1::Failed
        ) && !look.trying
        {
            kit::mark_drawn(look)
        } else {
            1.0
        },
        th.card,
    );
    // The numbers: they roll when a result comes in.
    let top = r.y + pad + scaled(&th, 26);
    let col = (r.w - pad * 2) / NUMBERS.len() as i32;
    let rolling = (!look.trying && look.moves()).then_some(look.since_ms);
    for (at, (name, _, _)) in NUMBERS.iter().enumerate() {
        let x = r.x + pad + col * at as i32;
        let (value, was) = number(state, at);
        let style = kit::digits(th.text(
            15,
            if at == 2 && value > 0 {
                th.attention
            } else {
                th.ink
            },
        ))
        .semibold();
        let (old, new) = (
            format::text(format_args!("{was}")),
            format::text(format_args!("{value}")),
        );
        let w = kit::ticker_width(style, 2);
        kit::ticker(
            surface,
            x + w,
            top,
            style,
            old.as_str(),
            new.as_str(),
            2,
            rolling
                .filter(|_| was != value)
                .map(|t| t.saturating_sub(STAGGER_MS * at as u64)),
            TICKER_MS,
        );
        let _ = paint::text(
            surface,
            x,
            top + kit::line_h(style) + scaled(&th, 1),
            th.text(11, th.ink_faint),
            name,
            col - scaled(&th, 6),
        );
    }
    // The line under the numbers.
    let note_y = top + scaled(&th, 46);
    let note = match state {
        ShellPartStateV1::Running => "02:14 現在 · 3 件目の候補を複製した VM で比べている",
        ShellPartStateV1::Failed => "02:14 に止まった: ホスト側の利用量が上限に届いた",
        _ => "利用量は上限の 62% · 範囲の外の 2 件が判断待ち",
    };
    let _ = text_fit(
        surface,
        r.x + pad,
        note_y,
        th.text(
            11,
            if state == ShellPartStateV1::Failed {
                th.attention
            } else {
                th.ink_soft
            },
        ),
        note,
        r.w - pad * 2,
    );
    paint::blend_rect(
        surface,
        ShellRect {
            x: r.x + pad,
            y: g.sections_y - scaled(&th, 4),
            w: r.w - pad * 2,
            h: 1,
        },
        th.line,
        th.line_alpha.max(30) / 3,
    );
    // The sections.
    for (at, rect) in section_rects(&th, r, look).iter().enumerate() {
        let (name, lines) = SECTIONS[at];
        let (lit, held) = touch(look, at as u8);
        row_wash(
            surface,
            ShellRect {
                h: g.head_h - 2,
                ..*rect
            },
            lit,
            held,
        );
        let cy = rect.y + g.head_h / 2;
        let t = open_t(look, at);
        // A small arrow that turns as the section opens.
        let ax = (r.x + pad + scaled(&th, 4)) as f32;
        let ay = cy as f32;
        let a = core::f32::consts::FRAC_PI_2 * t;
        let (s, c) = (libm::sinf(a), libm::cosf(a));
        let pt = |dx: f32, dy: f32| (ax + dx * c - dy * s, ay + dx * s + dy * c);
        let color = th.ink_faint;
        paint::line(surface, pt(-2.0, -3.5), pt(2.0, 0.0), 1.4, color, 255);
        paint::line(surface, pt(2.0, 0.0), pt(-2.0, 3.5), 1.4, color, 255);
        let _ = paint::text(
            surface,
            r.x + pad + scaled(&th, 14),
            th.text_top(cy, 12),
            th.text(12, th.ink).semibold(),
            name,
            r.w / 2,
        );
        if t > 0.0 {
            let clip = ShellRect {
                x: r.x + pad,
                y: rect.y + g.head_h,
                w: r.w - pad * 2,
                h: rect.h - g.head_h,
            };
            for (k, line) in lines.iter().enumerate() {
                // While the night runs, the panel's trial has not ended yet.
                if at == 0 && k == 1 && look.state == ShellPartStateV1::Running && !look.trying {
                    continue;
                }
                let line = if at == 0 && k == 0 && taken_back(look) {
                    &TAKEN_BACK
                } else {
                    line
                };
                let y = rect.y + g.head_h - scaled(&th, 2) + k as i32 * g.line_h;
                let _ = kit::text_in(
                    surface,
                    clip,
                    r.x + pad + scaled(&th, 14),
                    y,
                    th.text(11, kit::faded(th.card, th.ink_soft, t)),
                    line,
                );
            }
        }
    }
    // What went in by itself can be taken back from here.
    if let Some(back) = back_rect(&th, r, look) {
        button(
            surface,
            back,
            look,
            SECTIONS.len() as u8,
            "戻す",
            ButtonLevel::Normal,
        );
    } else if taken_back(look) && open_t(look, 0) > 0.0 {
        let head = section_rects(&th, r, look)[0];
        let _ = paint::text_right(
            surface,
            r.right() - pad,
            th.text_top(head.y + g.head_h / 2, 11),
            th.text(11, th.ink_soft),
            "戻した · 1.0.0",
            r.w / 3,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.clock_ms == 0 || look.at_rest_now() {
        return false;
    }
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within((TICKER_MS + STAGGER_MS * 4).max(kit::MARK_MS).max(MOVE_MS))
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let g = geometry(th, r);
    let mut out = Controls::NONE;
    for rect in section_rects(th, r, look) {
        out.push(ShellRect {
            h: g.head_h - 2,
            ..rect
        });
    }
    if let Some(back) = back_rect(th, r, look) {
        out.push(back);
    }
    out
}

/// True once the person took back what went in by itself.
fn taken_back(look: &PartLook) -> bool {
    look.trying && look.value & BACK != 0
}

/// Where "戻す" stands: on the head of the first section while it is open
/// and what went in by itself was not taken back.
fn back_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Option<ShellRect> {
    if taken_back(look) || open_t(look, 0) < 1.0 {
        return None;
    }
    let g = geometry(th, r);
    let first = section_rects(th, r, look)[0];
    let w = super::super::super::widgets::button_width(th, "戻す");
    let h = g.head_h - scaled(th, 4);
    Some(ShellRect {
        x: r.right() - scaled(th, 12) - w,
        y: first.y + (g.head_h - h) / 2 - 1,
        w,
        h,
    })
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let current = if tried.changed_ms == 0 {
        1
    } else {
        tried.value
    };
    let next = match usize::from(control) {
        // "戻す": what went in by itself is taken back.
        at if at == SECTIONS.len() => current | BACK,
        at if at < SECTIONS.len() => {
            let at = at as u16 + 1;
            let open = if current & OPEN == at { 0 } else { at };
            current & !OPEN | open
        }
        _ => return None,
    };
    Some(
        ShellPartsTryV1 {
            value: current,
            ..*tried
        }
        .valued(next, now_ms),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-recap",
    group: ShellPartGroupV1::Runs,
    name: "作業のまとめ",
    role: "朝に見る夜間の結果のまとめ。自動で入れた・自動で戻した・確認待ち・断ったの数と、その中身。結果が届くと数が回り、項を押すと開く。自動で入れたものはここから戻せる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
