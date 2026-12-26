//! agent-issue-stack（問題の山）: the open problems piled by weight — what
//! stops the system at the bottom, what makes it slow over it, what only
//! looks wrong at the top — each a block as thick as it weighs, with its
//! weight written on it (never told by color alone). When the record adds a
//! problem it takes its place by weight and the blocks over it make room;
//! when one is fixed it goes and the blocks over it settle, eased out.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// A problem: what, where, its weight (3 stops, 2 slows, 1 looks wrong),
/// and what is said of it.
type Problem = (&'static str, &'static str, u8, &'static str);

const PROBLEMS: [Problem; 6] = [
    (
        "監督 0.3.0 が再開で落ちる",
        "swapd",
        3,
        "successor_failed:RuntimeError · 0.2.0 に戻して続けた",
    ),
    (
        "perl が空のファイル",
        "rootfs",
        2,
        "/usr/bin/perl が 0 バイト · 組み直しを調べ中",
    ),
    (
        "待機中に accept4 が回り続ける",
        "displayos",
        2,
        "毎秒 約 5,000 回 · 0.9 コア",
    ),
    (
        "Ctrl+R の文字が出ない",
        "端末",
        1,
        "履歴検索の文字が表示されない（12-01）",
    ),
    (
        "IPv6 の接続を 6 秒待つ",
        "NetworkOS",
        3,
        "到達不能を読まず SYN を送り直す",
    ),
    (
        "perl が無いと起動しない",
        "rootfs",
        3,
        "重さが上がった: 起動の手順が perl を呼ぶ",
    ),
];

/// The pile from the bottom up at rest, and after the change of `state`,
/// with the problem that changed and how.
fn piles(state: ShellPartStateV1) -> (&'static [usize], &'static [usize], Option<usize>, Work) {
    const REST: &[usize] = &[0, 1, 2, 3];
    match state {
        ShellPartStateV1::Running => (REST, &[4, 0, 1, 2, 3], Some(4), Work::Running),
        ShellPartStateV1::Done => (REST, &[0, 1, 3], Some(2), Work::Done),
        ShellPartStateV1::Failed => (REST, &[5, 0, 2, 3], Some(5), Work::Failed),
        _ => (REST, REST, None, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn thick(th: &ShellThemeV1, weight: u8) -> i32 {
    scaled(th, 12 + 4 * i32::from(weight))
}

/// Where each problem lies on `pile` (from the bottom of the body up).
fn place(th: &ShellThemeV1, r: ShellRect, pile: &[usize], at: usize) -> Option<ShellRect> {
    let f = diagram::frame(th, r);
    let gap = scaled(th, 3);
    let mut bottom = f.body.bottom();
    for p in pile {
        let h = thick(th, PROBLEMS[*p].2);
        if *p == at {
            return Some(ShellRect {
                x: f.body.x,
                y: bottom - h,
                w: f.body.w - scaled(th, 66),
                h,
            });
        }
        bottom -= h + gap;
    }
    None
}

fn weight_words(weight: u8) -> &'static str {
    match weight {
        3 => "止まる",
        2 => "遅い",
        _ => "見た目",
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (rest, after, changed, work) = piles(look.state);
    let aside = super::super::super::format::text(format_args!("開いている {} 件", after.len()));
    diagram::head(surface, f.head, "問題の山", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    let t = if look.trying || look.at_rest_now() || look.clock_ms == 0 {
        1.0
    } else {
        look.out(0, SHOW_MS + MOVE_MS)
    };
    // The counts by weight, at the right.
    let counts_x = f.body.right() - scaled(&th, 58);
    for (k, weight) in [3u8, 2, 1].iter().enumerate() {
        let n = after.iter().filter(|p| PROBLEMS[**p].2 == *weight).count();
        let words =
            super::super::super::format::text(format_args!("{} {n}", weight_words(*weight)));
        let y = f.body.bottom() - scaled(&th, 8) - scaled(&th, 16) * k as i32;
        let _ = diagram::fit(
            surface,
            counts_x,
            th.text_top(y, 11),
            diagram::note(&th, th.ink_soft),
            words.as_str(),
            scaled(&th, 58),
        );
    }
    for (k, (what, place_name, weight, _)) in PROBLEMS.iter().enumerate() {
        let (from, to) = (place(&th, r, rest, k), place(&th, r, after, k));
        let (rect, s) = match (from, to) {
            (Some(a), Some(b)) => (
                ShellRect {
                    y: a.y + libm::roundf((b.y - a.y) as f32 * t) as i32,
                    ..b
                },
                1.0,
            ),
            (Some(a), None) => (a, 1.0 - t),
            (None, Some(b)) => (
                ShellRect {
                    y: b.y - libm::roundf((1.0 - t) * scaled(&th, 16) as f32) as i32,
                    ..b
                },
                t,
            ),
            (None, None) => continue,
        };
        if s <= 0.0 {
            continue;
        }
        let control = after
            .iter()
            .position(|p| *p == k)
            .map_or(u8::MAX, |at| at as u8);
        let (lit, held) = diagram::touch(look, control);
        let on = chosen.is_some_and(|c| after.get(c) == Some(&k));
        let base: Rgb = match weight {
            3 => th.attention,
            2 => th.brand_low,
            _ => th.ink_faint,
        };
        paint::fill_round_rect(
            surface,
            rect,
            scaled(&th, 4),
            kit::faded(look.ground, base, 0.22 * s),
            255,
        );
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, rect, scaled(&th, 4), th.line, wash);
        }
        let edge = if on || changed == Some(k) {
            (
                if on {
                    look.live
                } else {
                    diagram::work_color(&th, work, look.live)
                },
                230,
            )
        } else {
            (kit::faded(look.ground, base, s), 170)
        };
        paint::stroke_round_rect(
            surface,
            rect,
            scaled(&th, 4),
            edge.0,
            (edge.1 as f32 * s) as u8,
        );
        let cy = rect.y + rect.h / 2;
        let pad = scaled(&th, 6);
        let tag = weight_words(*weight);
        let tag_w = scaled(&th, 36);
        diagram::fit_right(
            surface,
            rect.right() - pad,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink, s)),
            tag,
            tag_w,
        );
        let mark_w = if changed == Some(k) && work != Work::Waiting {
            scaled(&th, 14)
        } else {
            0
        };
        let w = diagram::fit(
            surface,
            rect.x + pad + mark_w,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink, s)),
            what,
            rect.w - pad * 2 - tag_w - mark_w - scaled(&th, 40),
        );
        let _ = diagram::fit(
            surface,
            rect.x + pad + mark_w + w + scaled(&th, 6),
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink_faint, s))),
            place_name,
            rect.right() - pad - tag_w - (rect.x + pad + mark_w + w + scaled(&th, 6)),
        );
        if mark_w > 0 {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                (rect.x + pad) as f32 + size / 2.0,
                cy as f32,
                size,
                work,
                look,
                kit::faded(look.ground, base, 0.22),
            );
        }
    }
    let said = |c: Option<usize>| match c.and_then(|c| after.get(c)) {
        Some(k) => PROBLEMS[*k].3,
        None => match look.state {
            ShellPartStateV1::Running => "IPv6 の 6 秒待ちを足しました。重さ 3 なので下へ",
            ShellPartStateV1::Done => "accept4 を直しました。上の山が下りました",
            ShellPartStateV1::Failed => "perl が起動を止めると分かり、重さを 3 に上げました",
            _ => "下ほど重い。厚さと言葉で重さを示します",
        },
    };
    let style = diagram::note(
        &th,
        if work == Work::Failed && chosen.is_none() {
            th.attention
        } else {
            th.ink_soft
        },
    );
    let old = (look.trying && look.value != look.was).then(|| said(diagram::was_chosen(look)));
    diagram::foot(
        surface,
        f.foot,
        old,
        said(chosen),
        style,
        chose_t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(
        look,
        SHOW_MS + MOVE_MS,
        piles(look.state).3 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let (_, after, _, _) = piles(look.state);
    for k in after {
        if let Some(rect) = place(th, r, after, *k) {
            out.push(rect);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, piles(tried.state).1.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-issue-stack",
    group: ShellPartGroupV1::Graphs,
    name: "問題の山",
    role: "開いている問題を重さで積む。止まるものを下、遅いものをその上、見た目だけのものを上に、重さの分だけ厚い札と言葉で示す。記録が足すと重さの場所に入り、直すと抜けて上が下りる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
