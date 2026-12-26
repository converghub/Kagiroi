//! agent-sequence（やりとりの順）: what passed between Claude Code in the
//! guest, Claude on the host, the package service and the live-swap
//! supervisor, in the order of the record, one arrow a message down their
//! lifelines. The arrows come in one after another as the state shows. The
//! last message of a request still answered has a ring turning on the
//! lifeline that answers; one that ended has its mark. Picking a message
//! says when it was and what it carried.

use super::super::super::layout::ShellRect;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Stroke, Work};

/// The lifelines, left to right.
const LINES: [Actor; 4] = [Actor::Guest, Actor::Host, Actor::Pkgd, Actor::Swapd];

/// A message: from, to (the same for one to itself), its label on the
/// arrow and what it carried.
type Message = (usize, usize, &'static str, &'static str);

/// The panel's swap from 1.0.0 to 2.0.0 (record of 2026-12-08, `seq` 4 to
/// 11).
const WENT_IN: [Message; 6] = [
    (
        0,
        1,
        "作って",
        "ゲスト → ホスト · パネル 2.0.0 を作ってほしい。証拠 2 件",
    ),
    (
        1,
        0,
        "2.0.0",
        "ホスト → ゲスト · 束を返した · sha256 d547d5aa…",
    ),
    (
        0,
        2,
        "pkg add",
        "1:09.7 installed live-swap-panel 2.0.0 · 照合済み",
    ),
    (2, 3, "替えて", "2:46.9 swap_requested 1.0.0 → 2.0.0"),
    (
        3,
        3,
        "試用",
        "2:47.2 started 2.0.0 · 境目から正常まで 705 ms",
    ),
    (
        3,
        0,
        "入れた",
        "2:47.8 applied · 再起動なし · 止まった間 194 ms",
    ),
];

/// The swap to the broken 3.0.0 and back (`seq` 5, 12 to 16).
const WENT_BACK: [Message; 6] = [
    (
        0,
        1,
        "作って",
        "ゲスト → ホスト · パネル 3.0.0 を作ってほしい",
    ),
    (
        1,
        0,
        "3.0.0",
        "ホスト → ゲスト · 束を返した · sha256 140963e5…",
    ),
    (
        0,
        2,
        "pkg add",
        "1:27.3 installed live-swap-panel 3.0.0 · 照合済み",
    ),
    (2, 3, "替えて", "3:11.2 swap_requested 2.0.0 → 3.0.0"),
    (
        3,
        3,
        "試用",
        "3:17.3 started 3.0.0 · 20 秒、正常の知らせなし",
    ),
    (
        3,
        0,
        "戻した",
        "3:37.5 rolled_back 3.0.0 → 2.0.0 · 入れ替え前の状態で続ける",
    ),
];

/// The messages shown in `state`, how many of them there are so far, and
/// how the last one stands.
fn shown(state: ShellPartStateV1) -> (&'static [Message; 6], usize, Work) {
    match state {
        ShellPartStateV1::Running => (&WENT_IN, 4, Work::Running),
        ShellPartStateV1::Done => (&WENT_IN, 6, Work::Done),
        ShellPartStateV1::Failed => (&WENT_BACK, 6, Work::Failed),
        _ => (&WENT_IN, 6, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 196))
}

/// Where lifeline `at` stands across.
fn line_x(th: &ShellThemeV1, r: ShellRect, at: usize) -> i32 {
    let f = diagram::frame(th, r);
    let span = f.body.w - scaled(th, 64);
    f.body.x + scaled(th, 32) + span * at as i32 / (LINES.len() as i32 - 1)
}

fn heads_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

/// The band of message `at`.
fn message_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + heads_h(th) + scaled(th, 2);
    let h = (f.body.bottom() - top) / 6;
    ShellRect {
        x: f.body.x,
        y: top + at as i32 * h,
        w: f.body.w,
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (messages, count, end) = shown(look.state);
    let aside = if look.state == ShellPartStateV1::Failed {
        "live-swap-panel 3.0.0"
    } else {
        "live-swap-panel 2.0.0"
    };
    diagram::head(surface, f.head, "やりとりの順", aside);
    let (chosen, chose_t) = diagram::chosen(look);
    // The heads and their lifelines.
    let heads_y = f.body.y;
    let bottom = f.body.bottom();
    for (at, who) in LINES.iter().enumerate() {
        let x = line_x(&th, r, at);
        let w = scaled(&th, 56);
        let head = ShellRect {
            x: x - w / 2,
            y: heads_y,
            w,
            h: heads_h(&th) - scaled(&th, 2),
        };
        diagram::dashed(
            surface,
            (x as f32 + 0.5, head.bottom() as f32),
            (x as f32 + 0.5, bottom as f32),
            1.0,
            th.line,
            diagram::line_alpha(&th),
            diagram::Dash::of(&th),
            1.0,
        );
        let mut node = diagram::Node::of(&th, *who, who.short());
        node.ink = th.ink;
        diagram::node(surface, head, &node, look.ground);
    }
    // The messages.
    for (at, (from, to, label, _)) in messages.iter().enumerate().take(count) {
        let band = message_rect(&th, r, at);
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, band, scaled(&th, 4), th.line, wash);
        }
        let last = at + 1 == count;
        let work = if last { end } else { Work::Done };
        let color = if on {
            look.live
        } else if last && end != Work::Waiting {
            diagram::work_color(&th, end, look.live)
        } else {
            th.ink_soft
        };
        let stroke = if last && end != Work::Waiting {
            let s = Stroke::strong(color);
            if end == Work::Failed { s.dashed() } else { s }
        } else if on {
            Stroke::strong(color)
        } else {
            Stroke {
                color: th.ink_faint,
                alpha: 200,
                ..Stroke::quiet(&th)
            }
        };
        let drawn = diagram::drawn(look, at);
        let (_, strength) = diagram::appear(&th, look, at);
        let arrow_y = (band.bottom() - scaled(&th, 5)) as f32;
        let (x0, x1) = (line_x(&th, r, *from) as f32, line_x(&th, r, *to) as f32);
        let label_room;
        let label_cx;
        if from == to {
            // To itself: out to the right and back.
            let out = scaled(&th, 16) as f32;
            let top = arrow_y - scaled(&th, 6) as f32;
            diagram::path(
                surface,
                &[
                    (x0, top),
                    (x0 + out, top),
                    (x0 + out, arrow_y),
                    (x0 + 2.0, arrow_y),
                ],
                stroke,
                drawn,
            );
            label_room = scaled(&th, 52);
            label_cx = x0 as i32 - label_room / 2 - scaled(&th, 4);
        } else {
            let dir = if x1 > x0 { 1.0 } else { -1.0 };
            diagram::path(
                surface,
                &[(x0, arrow_y), (x1 - dir * 2.0, arrow_y)],
                stroke,
                drawn,
            );
            label_room = libm::fabsf(x1 - x0) as i32 - scaled(&th, 8);
            label_cx = ((x0 + x1) / 2.0) as i32;
        }
        let ink = if on || last { th.ink } else { th.ink_soft };
        diagram::fit_center(
            surface,
            label_cx,
            th.text_top(arrow_y as i32 - scaled(&th, 7), 11),
            diagram::note(&th, kit::faded(look.ground, ink, strength)),
            label,
            label_room,
        );
        if last && work != Work::Waiting {
            let size = scaled(&th, 10) as f32;
            diagram::work_mark(surface, x1, arrow_y, size, work, look, look.ground);
        }
        // The number of the message, at the left.
        let no = super::super::super::format::text(format_args!("{}", at + 1));
        let _ = paint::text(
            surface,
            band.x,
            th.text_top(arrow_y as i32, 11),
            kit::digits(diagram::note(
                &th,
                kit::faded(look.ground, th.ink_dim, strength),
            )),
            no.as_str(),
            scaled(&th, 12),
        );
    }
    let said = |at: Option<usize>| match at {
        Some(at) => messages[at.min(count - 1)].3,
        None => match look.state {
            ShellPartStateV1::Running => "監督が 2.0.0 に替えています。正常の知らせを待っています",
            ShellPartStateV1::Done => "入れました。再起動はしていません",
            ShellPartStateV1::Failed => "3.0.0 は正常を知らせず、監督が 2.0.0 に戻しました",
            _ => "記録の順に 6 件。選ぶと、時刻と中身が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if look.state == ShellPartStateV1::Failed && chosen.is_none() {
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
    let works = shown(look.state).2 == Work::Running;
    diagram::moving(look, diagram::drawn_ms(5), works)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let (_, count, _) = shown(look.state);
    for at in 0..count {
        out.push(message_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, shown(tried.state).1, now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-sequence",
    group: ShellPartGroupV1::Graphs,
    name: "やりとりの順",
    role: "ゲストの Claude、ホスト側の Claude、pkgd、入れ替えの監督のあいだのやりとりを、記録の順に矢印で並べる。答えを待つ最後の矢印の先だけで輪が回り、終わると印になる",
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
