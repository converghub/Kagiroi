//! rerank-list（並べ直しの一覧）: candidates in order, each with its score
//! as a bar and a number. First they stand in the order they were found
//! (the smallest change first); measured, they are put in the order of
//! their scores: each row slides to its new place along `ease_out` and says
//! how far it moved, up or down, with an arrow and a number. A candidate
//! outside the range that goes ahead by itself stays last and says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The candidates in the order they were found: name, score (0 to 100;
/// `None` outside the range) and where they stand once measured.
const ROWS: [(&str, Option<u32>, usize); 5] = [
    ("B 10 ms ごとに見る（1 行）", Some(62), 2),
    ("A 接続を待つ（5 行）", Some(91), 0),
    ("C 1 ms ごとに見る（1 行）", Some(40), 3),
    ("D 読み口を分ける（40 行）", Some(78), 1),
    ("E カーネルで待つ", None, 4),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        common::head_h(th) + row_h(th) * ROWS.len() as i32 + common::foot_h(th) + scaled(th, 2),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("計測中", th.brand_low, None),
        ShellPartStateV1::Done => t("計測で並べ直した", th.ok, Some(kit::Mark::Check)),
        _ => t("見つけた順", th.ink_soft, None),
    }
}

/// How far the rows have gone from the order found to the order measured:
/// 0.0 to 1.0, and how far they had gone before.
fn moved(look: &PartLook) -> f32 {
    if look.trying {
        let to = f32::from(look.value.min(1));
        let from = common::was(look).map_or(to, |w| f32::from(w.min(1)));
        return from + (to - from) * look.value_out(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Done => look.out(0, SHOW_MS),
        _ => 0.0,
    }
}

fn toggle_words(look: &PartLook) -> &'static str {
    if look.value == 1 {
        "見つけた順に戻す"
    } else {
        "計測で並べ直す"
    }
}

fn toggle_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    common::button_at(
        th,
        r.right(),
        r.bottom() - common::button_h(th),
        toggle_words(look),
    )
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = if look.trying {
        if look.value == 1 {
            ShellPartStateV1::Done
        } else {
            ShellPartStateV1::Idle
        }
    } else {
        look.state
    };
    let now = tag(&th, state);
    let ring = if state == ShellPartStateV1::Running {
        scaled(&th, 16)
    } else {
        0
    };
    let cy = common::head(
        surface,
        r,
        "直し方の候補",
        None,
        common::tag_w(&th, &now) + ring,
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    if ring > 0 {
        common::stand_mark(
            surface,
            (r.right() - common::tag_w(&th, &now) - ring / 2 - 2) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let t = moved(look);
    let rank_w = scaled(&th, 18);
    let bar_w = scaled(&th, 70);
    let num_w = scaled(&th, 26);
    let arrow_w = scaled(&th, 30);
    let bar_x = r.right() - arrow_w - num_w - bar_w - scaled(&th, 8);
    let list = ShellRect {
        x: r.x,
        y: top,
        w: r.w,
        h: rh * ROWS.len() as i32,
    };
    kit::inside(surface, list, |surface, list| {
        // On a surface of pixels the list is drawn on its own copy, where
        // it starts elsewhere.
        let ox = list.x - r.x;
        let bar_x = bar_x + ox;
        for (found, (name, score, measured)) in ROWS.iter().enumerate() {
            let y =
                list.y as f32 + rh as f32 * (found as f32 + (*measured as f32 - found as f32) * t);
            let y = libm::roundf(y) as i32;
            let rcy = y + rh / 2;
            let place = if t >= 0.5 { *measured } else { found };
            let no = super::super::super::format::text(format_args!("{}", place + 1));
            let _ = paint::text(
                surface,
                list.x + scaled(&th, 2),
                th.text_top(rcy, 11),
                common::mono(&th, 11, th.ink_faint),
                no.as_str(),
                rank_w,
            );
            let out = score.is_none();
            let _ = common::text_fit(
                surface,
                list.x + rank_w + scaled(&th, 4),
                th.text_top(rcy, 12),
                th.text(12, if out { th.ink_faint } else { th.ink }),
                name,
                bar_x - list.x - rank_w - scaled(&th, 12),
            );
            match score {
                Some(s) => {
                    common::bar(
                        surface,
                        ShellRect {
                            x: bar_x,
                            y: rcy - 2,
                            w: bar_w,
                            h: 4,
                        },
                        *s as f32 / 100.0,
                        if *measured == 0 && t > 0.5 {
                            th.ok
                        } else {
                            look.live
                        },
                        220,
                    );
                    let num = super::super::super::format::text(format_args!("{s}"));
                    let _ = paint::text_right(
                        surface,
                        bar_x + bar_w + scaled(&th, 6) + num_w - scaled(&th, 4),
                        th.text_top(rcy, 11),
                        common::mono(&th, 11, th.ink_soft),
                        num.as_str(),
                        num_w,
                    );
                }
                None => {
                    let _ = common::text_fit(
                        surface,
                        bar_x,
                        th.text_top(rcy, 11),
                        th.text(11, th.ink_faint),
                        "範囲の外",
                        bar_w + num_w,
                    );
                }
            }
            // How far it moved: an arrow up or down and the places.
            let shift = found as i32 - *measured as i32;
            if shift != 0 && t > 0.0 {
                let ax = (r.right() + ox - arrow_w + scaled(&th, 6)) as f32;
                let up = shift > 0;
                let color = kit::faded(look.ground, if up { th.ok } else { th.ink_soft }, t);
                let (tip, dir) = if up {
                    ((ax, rcy as f32 - 4.0), (0.0, -1.0))
                } else {
                    ((ax, rcy as f32 + 4.0), (0.0, 1.0))
                };
                paint::line(
                    surface,
                    (ax, rcy as f32 + if up { 4.0 } else { -4.0 }),
                    tip,
                    1.3,
                    color,
                    230,
                );
                common::arrow_head(surface, tip, dir, 3.5, color, 230);
                let n = super::super::super::format::text(format_args!("{}", shift.unsigned_abs()));
                let _ = paint::text(
                    surface,
                    ax as i32 + scaled(&th, 6),
                    th.text_top(rcy, 11),
                    common::mono(&th, 11, color),
                    n.as_str(),
                    scaled(&th, 14),
                );
            }
        }
    });
    if look.trying {
        let words = toggle_words(look);
        common::button(
            surface,
            toggle_rect(&th, r, look),
            look,
            0,
            words,
            ButtonLevel::Normal,
        );
        let says = if look.value == 1 {
            "CPU を重く、変更の行数を軽く見た点数"
        } else {
            "見つけた順（変更の小さい順）"
        };
        common::foot(
            surface,
            r,
            r.x,
            toggle_rect(&th, r, look).x - scaled(&th, 8),
            None,
            says,
            th.text(11, th.ink_soft),
            1.0,
            look.ground,
        );
    } else {
        let says = match look.state {
            ShellPartStateV1::Done => "複製した VM の計測で並べ直した。A が先頭",
            ShellPartStateV1::Running => "複製した VM で 4 つを計測している",
            _ => "見つけた順（変更の小さい順）",
        };
        common::foot(
            surface,
            r,
            r.x,
            r.right(),
            None,
            says,
            th.text(11, th.ink_soft),
            1.0,
            look.ground,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(MOVE_MS).max(kit::MARK_MS)),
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
    id: "rerank-list",
    group: ShellPartGroupV1::Decisions,
    name: "並べ直しの一覧",
    role: "候補を点数の棒と数で並べ、計測の結果で並べ直す。行は新しい場所へ滑り、上がったか下がったかを矢印と数で示す。範囲の外の候補は最後に残り、そう書く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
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
