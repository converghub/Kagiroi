//! agent-flame-graph（時間の積み重ね）: where the time of one swap went, as
//! frames stacked by what holds what — the whole swap at the top, its
//! stretches under it, their pieces under those — each as wide as it took,
//! with the supervisor's timings of the record (`timings_ms`). Pressing a
//! frame widens it to the whole width, eased out, so that a piece of a few
//! milliseconds can be read; pressing it again goes back. A stretch still
//! open has a dashed end and a ring while the record says it goes on.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// A frame: its name, its depth, from and to (ms from the request), and
/// what is said of it.
type Frame = (&'static str, usize, u32, u32, &'static str);

/// The panel's swap to 2.0.0 (record `seq` 8 to 11, and the panel host's
/// `held_picture`).
const WENT_IN: [Frame; 7] = [
    (
        "入れ替え 1 回",
        0,
        0,
        858,
        "swap_requested から正常まで 858 ms（seq 8〜11）",
    ),
    (
        "境目を待つ",
        1,
        0,
        153,
        "request_to_boundary 153 ms · 次の確定を待つ",
    ),
    (
        "境目から正常まで",
        1,
        153,
        858,
        "boundary_to_healthy 705 ms",
    ),
    ("新しい子", 2, 153, 245, "boundary_to_new_started 92 ms"),
    (
        "最初の確定",
        2,
        245,
        347,
        "boundary_to_first_checkpoint 194 ms · 絵が止まったのは 199 ms",
    ),
    (
        "正常の知らせ",
        2,
        347,
        858,
        "最初の確定から正常の知らせまで 511 ms",
    ),
    (
        "古い子",
        3,
        153,
        172,
        "boundary_to_old_reaped 19 ms · 古い子の回収",
    ),
];

/// The broken 3.0.0 taken back (`seq` 12 to 15).
const WENT_BACK: [Frame; 7] = [
    (
        "入れ替え 1 回",
        0,
        0,
        26_303,
        "swap_requested から戻すまで 26.3 秒（seq 12〜15）",
    ),
    ("境目を待つ", 1, 0, 6_031, "頼まれてから境目まで 6.0 秒"),
    (
        "試用",
        1,
        6_031,
        26_303,
        "boundary_to_rollback 20,272 ms · 正常の知らせなし",
    ),
    ("新しい子", 2, 6_031, 6_092, "3.0.0 の起動 61 ms"),
    (
        "知らせを待つ",
        2,
        6_092,
        26_303,
        "20 秒待っても正常を知らせなかった",
    ),
    (
        "戻す",
        3,
        26_092,
        26_303,
        "rolled_back · 入れ替え前の状態で 2.0.0 を続ける",
    ),
    ("", 9, 0, 0, ""),
];

/// The frames shown in `state`, how many, the frame still open, and how
/// the swap stands.
fn frames(state: ShellPartStateV1) -> (&'static [Frame; 7], usize, Option<usize>, Work) {
    match state {
        ShellPartStateV1::Running => (&WENT_IN, 7, Some(5), Work::Running),
        ShellPartStateV1::Done => (&WENT_IN, 7, None, Work::Done),
        ShellPartStateV1::Failed => (&WENT_BACK, 6, None, Work::Failed),
        _ => (&WENT_IN, 7, None, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 150))
}

/// The span of ms across the width, widened toward `zoom` `t` of the way.
fn span(list: &[Frame; 7], zoom: Option<usize>, was: Option<usize>, t: f32) -> (f32, f32) {
    let whole = (0.0, list[0].3 as f32);
    let of = |z: Option<usize>| z.map_or(whole, |z| (list[z].2 as f32, list[z].3 as f32));
    let (a, b) = (of(was), of(zoom));
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn frame_rect(th: &ShellThemeV1, r: ShellRect, f: &Frame, view: (f32, f32)) -> Option<ShellRect> {
    let fr = diagram::frame(th, r);
    let h = scaled(th, 20);
    let gap = scaled(th, 2);
    let across =
        |ms: f32| fr.body.x as f32 + (ms - view.0) / (view.1 - view.0).max(1.0) * fr.body.w as f32;
    let x0 = libm::roundf(across(f.2 as f32)).max(fr.body.x as f32) as i32;
    let x1 = libm::roundf(across(f.3 as f32)).min(fr.body.right() as f32) as i32;
    if x1 <= fr.body.x || x0 >= fr.body.right() {
        return None;
    }
    Some(ShellRect {
        x: x0,
        y: fr.body.y + (h + gap) * f.1 as i32,
        w: (x1 - x0).max(1),
        h,
    })
}

/// Where the record was read while the swap still went on (ms from the
/// request).
const NOW_MS: u32 = 763;

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let fr = diagram::frame(&th, r);
    let (list, count, open, work) = frames(look.state);
    diagram::head(
        surface,
        fr.head,
        "時間の積み重ね",
        if work == Work::Failed {
            "パネル 3.0.0 · 戻した"
        } else {
            "パネル 2.0.0 · 記録の ms"
        },
    );
    let (chosen, chose_t) = diagram::chosen(look);
    let was = diagram::was_chosen(look);
    let view = span(
        list,
        chosen,
        if look.value != look.was { was } else { chosen },
        chose_t,
    );
    for (k, frame) in list.iter().enumerate().take(count) {
        let Some(rect) = frame_rect(&th, r, frame, view) else {
            continue;
        };
        if rect.w <= 2 {
            // Too short to see at this width: a hairline marks where.
            paint::fill_rect(surface, ShellRect { w: 1, ..rect }, th.ink_faint);
            continue;
        }
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let (_, s) = diagram::appear(&th, look, frame.1);
        let deep = frame.1 as f32 / 3.0;
        let failed = work == Work::Failed && (k == 2 || k == 4);
        let base: Rgb = if failed {
            th.attention
        } else {
            paint::mix(th.brand, th.brand_low, deep)
        };
        let fill = kit::faded(look.ground, base, (0.30 + 0.12 * (1.0 - deep)) * s);
        let is_open = open.is_some() && frame.2 < NOW_MS && frame.3 > NOW_MS;
        let visible = if is_open {
            let x1 = frame_rect(&th, r, &("", frame.1, frame.2, NOW_MS, ""), view)
                .map_or(rect.x + 1, |done| done.right());
            ShellRect {
                w: (x1 - rect.x).clamp(1, rect.w),
                ..rect
            }
        } else {
            rect
        };
        paint::fill_round_rect(surface, visible, scaled(&th, 3), fill, 255);
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, visible, scaled(&th, 3), th.line, wash);
        }
        let edge = if on {
            (look.live, 235)
        } else {
            (kit::faded(look.ground, base, s), 150)
        };
        if is_open {
            paint::stroke_round_rect(surface, visible, scaled(&th, 3), edge.0, edge.1);
            // Its end is not known yet: dashed on to where it may go.
            diagram::dashed(
                surface,
                (visible.right() as f32, (visible.y + visible.h / 2) as f32),
                (
                    rect.right() as f32 - 1.0,
                    (visible.y + visible.h / 2) as f32,
                ),
                1.0,
                th.ink_faint,
                160,
                diagram::Dash::of(&th),
                1.0,
            );
        } else {
            paint::stroke_round_rect(surface, visible, scaled(&th, 3), edge.0, edge.1);
        }
        // Its name and length, as room allows.
        let ms = frame.3 - frame.2;
        let length = if ms >= 10_000 {
            super::super::super::format::text(format_args!("{}.{} 秒", ms / 1000, ms % 1000 / 100))
        } else {
            super::super::super::format::text(format_args!("{ms} ms"))
        };
        let cy = visible.y + visible.h / 2;
        let pad = scaled(&th, 4);
        let marked = k == 0 && matches!(work, Work::Done | Work::Failed);
        let mark_w = if marked { scaled(&th, 14) } else { 0 };
        let room = visible.w - pad * 2 - mark_w;
        let ink = kit::faded(look.ground, if on { th.ink } else { th.ink_soft }, s);
        let name_w = paint::measure(frame.0, diagram::note(&th, ink));
        let len_w = paint::measure(length.as_str(), kit::digits(diagram::note(&th, ink)));
        if room >= name_w + len_w + pad {
            let _ = paint::text(
                surface,
                visible.x + pad,
                th.text_top(cy, 11),
                diagram::note(&th, ink),
                frame.0,
                room,
            );
            if !is_open {
                diagram::fit_right(
                    surface,
                    visible.right() - pad - mark_w,
                    th.text_top(cy, 11),
                    kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink_faint, s))),
                    length.as_str(),
                    len_w,
                );
            }
        } else if room > scaled(&th, 14) {
            let _ = diagram::fit(
                surface,
                visible.x + pad,
                th.text_top(cy, 11),
                diagram::note(&th, ink),
                frame.0,
                room,
            );
        }
        if (is_open && k == open.unwrap_or(usize::MAX))
            || (k == 0 && matches!(work, Work::Done | Work::Failed))
        {
            let size = scaled(&th, 9) as f32;
            let at_x = if is_open {
                visible.right() as f32
            } else {
                visible.right() as f32 - size
            };
            diagram::work_mark(
                surface,
                at_x,
                cy as f32,
                size,
                if is_open { Work::Running } else { work },
                look,
                look.ground,
            );
        }
    }
    // The scale under the frames.
    let deepest = list.iter().take(count).map(|f| f.1).max().unwrap_or(0);
    let scale_y = fr.body.y + (scaled(&th, 22)) * (deepest as i32 + 1) + scaled(&th, 6);
    if scale_y + scaled(&th, 10) <= fr.body.bottom() {
        let left = super::super::super::format::text(format_args!("{} ms", view.0 as u32));
        let right = super::super::super::format::text(format_args!("{} ms", view.1 as u32));
        let style = kit::digits(diagram::note(&th, th.ink_dim));
        let _ = paint::text(
            surface,
            fr.body.x,
            th.text_top(scale_y + 4, 11),
            style,
            left.as_str(),
            fr.body.w / 2,
        );
        diagram::fit_right(
            surface,
            fr.body.right(),
            th.text_top(scale_y + 4, 11),
            style,
            right.as_str(),
            fr.body.w / 2,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => list[c.min(count - 1)].4,
        None => match look.state {
            ShellPartStateV1::Running => "正常の知らせを待っています。境目から 610 ms",
            ShellPartStateV1::Done => "858 ms で入りました。絵が止まったのは 199 ms",
            ShellPartStateV1::Failed => "20 秒待って戻しました。時間のほとんどは試用",
            _ => "枠を押すと、その時間が幅いっぱいに広がります",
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
    let old = (look.trying && look.value != look.was).then(|| said(was));
    diagram::foot(
        surface,
        fr.foot,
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
        diagram::appear_ms(4).max(MOVE_MS),
        frames(look.state).3 == Work::Running,
    )
}

/// The frames that show when `chosen` is widened, with where they are:
/// what the keyboard steps through.
fn shown(
    th: &ShellThemeV1,
    r: ShellRect,
    state: ShellPartStateV1,
    chosen: Option<usize>,
) -> impl Iterator<Item = (usize, ShellRect)> {
    let (list, count, _, _) = frames(state);
    let view = span(list, chosen, chosen, 1.0);
    let body = diagram::frame(th, r).body;
    let least = scaled(th, 6);
    let th = *th;
    list.iter()
        .enumerate()
        .take(count)
        .filter_map(move |(k, frame)| {
            let rect = frame_rect(&th, r, frame, view)?;
            let x = rect.x.min(body.right() - least);
            Some((
                k,
                ShellRect {
                    x,
                    w: rect.w.max(least).min(body.right() - x),
                    ..rect
                },
            ))
        })
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let (chosen, _) = diagram::chosen(look);
    for (_, rect) in shown(th, r, look.state, chosen) {
        out.push(rect);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    // Where the frames lie does not depend on the size here: only which
    // show, and they show in any rectangle alike.
    let th = ShellThemeV1::MIDNIGHT;
    let (w, h) = size(&th);
    let r = ShellRect { x: 0, y: 0, w, h };
    let chosen = usize::from(tried.value).checked_sub(1);
    let (k, _) = shown(&th, r, tried.state, chosen).nth(usize::from(control))?;
    let value = k as u16 + 1;
    let value = if tried.value == value { 0 } else { value };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-flame-graph",
    group: ShellPartGroupV1::Graphs,
    name: "時間の積み重ね",
    role: "1 回の入れ替えの時間を、全体の下にその区間、その下に中身と積み、かかった長さの幅で描く。値は監督の記録の timings_ms。枠を押すとその時間が幅いっぱいに広がり、数 ms の中身も読める",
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
