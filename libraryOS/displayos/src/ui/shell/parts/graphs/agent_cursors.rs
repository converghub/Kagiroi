//! agent-cursors（エージェントの居場所）: who is looking where in one file —
//! a mark of each one's own shape and name at the line and column its
//! record gives, over the lines of the file. A mark is drawn only where a
//! record put it, and moves to a new place, eased out, only when a new
//! record says it moved; nothing drifts by itself. Two that would change
//! the same line are marked as meeting there.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor};

/// The file's lines: their numbers and what they say.
const LINES: [(u16, &str); 6] = [
    (38, "fn serve(listener: &Listener) {"),
    (39, "    loop {"),
    (40, "        match listener.accept4() {"),
    (41, "            Err(EAGAIN) => continue,"),
    (42, "            Ok(conn) => spawn(conn),"),
    (43, "        }"),
];

/// Whose marks, and what each is doing at its place.
const WHO: [(Actor, &str); 3] = [
    (Actor::Guest, "ゲスト"),
    (Actor::Host, "ホスト"),
    (Actor::Me, "本人"),
];

/// Where each one is (line by place, column in characters) and what it is
/// doing there, in `state`; and where it was before the change.
fn places(state: ShellPartStateV1) -> [((usize, usize), (usize, usize), &'static str); 3] {
    match state {
        ShellPartStateV1::Running => [
            ((2, 14), (3, 12), "読んでいる · 41 行（2 秒前）"),
            ((5, 8), (5, 8), "待っている · 43 行"),
            ((0, 3), (0, 3), "見ている · 38 行"),
        ],
        ShellPartStateV1::Done => [
            ((3, 12), (3, 12), "直した · 41 行を poll で待つ形に"),
            ((5, 8), (3, 26), "確かめた · 41 行（check 合格）"),
            ((0, 3), (0, 3), "見ている · 38 行"),
        ],
        ShellPartStateV1::Failed => [
            ((3, 12), (3, 12), "直している · 41 行"),
            ((5, 8), (3, 20), "直している · 41 行。ゲストと同じ行"),
            ((0, 3), (0, 3), "見ている · 38 行"),
        ],
        _ => [
            ((2, 14), (2, 14), "読んでいる · 40 行"),
            ((5, 8), (5, 8), "待っている · 43 行"),
            ((0, 3), (0, 3), "見ている · 38 行"),
        ],
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn code(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    ShellRect {
        h: f.body.h - legend_h(th),
        ..f.body
    }
}

fn legend_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

/// The entry of `who` in the legend under the file: its mark, name and
/// line (also its control).
fn entry(th: &ShellThemeV1, r: ShellRect, who: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = f.body.w / WHO.len() as i32;
    ShellRect {
        x: f.body.x + w * who as i32,
        y: f.body.bottom() - legend_h(th) + scaled(th, 3),
        w: w - scaled(th, 4),
        h: legend_h(th) - scaled(th, 3),
    }
}

fn line_h(th: &ShellThemeV1, r: ShellRect) -> i32 {
    (code(th, r).h - scaled(th, 4)) / LINES.len() as i32
}

/// Where a place (line, column) lies.
fn spot(th: &ShellThemeV1, r: ShellRect, (line, col): (usize, usize)) -> (f32, f32) {
    let c = code(th, r);
    let digit = paint::measure("0", kit::digits(th.text(11, th.ink))) as f32;
    let x = (c.x + scaled(th, 26)) as f32 + digit * col as f32;
    let y = (c.y + scaled(th, 2) + line_h(th, r) * line as i32) as f32;
    (x.min((c.right() - scaled(th, 4)) as f32), y)
}

/// The small tag of a mark at `at`: just over the place, its shape in it.
fn tag(th: &ShellThemeV1, r: ShellRect, at: (f32, f32)) -> ShellRect {
    let c = code(th, r);
    let side = scaled(th, 11);
    let x = (at.0 as i32 - side / 2).clamp(c.x + 1, c.right() - side - 1);
    let y = if at.1 as i32 - side + 2 < c.y + 1 {
        at.1 as i32 + line_h(th, r) - 2
    } else {
        at.1 as i32 - side + 2
    };
    ShellRect {
        x,
        y,
        w: side,
        h: side,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(
        surface,
        f.head,
        "エージェントの居場所",
        "displayos/src/listen.rs",
    );
    let (chosen, chose_t) = diagram::chosen(look);
    let c = code(&th, r);
    paint::fill_round_rect(surface, c, scaled(&th, 6), th.card, 255);
    paint::stroke_round_rect(
        surface,
        c,
        scaled(&th, 6),
        th.line,
        diagram::line_alpha(&th),
    );
    let lh = line_h(&th, r);
    let at = places(look.state);
    let meet = look.state == ShellPartStateV1::Failed;
    let changed = look.state == ShellPartStateV1::Done;
    for (k, (no, words)) in LINES.iter().enumerate() {
        let y = c.y + scaled(&th, 2) + lh * k as i32;
        let cy = y + lh / 2;
        let row = ShellRect {
            x: c.x + 1,
            y,
            w: c.w - 2,
            h: lh,
        };
        if (meet || changed) && k == 3 {
            let color = if meet { th.attention } else { th.ok };
            paint::fill_rect(surface, row, kit::faded(th.card, color, 0.12));
            paint::fill_rect(
                surface,
                ShellRect {
                    w: scaled(&th, 2),
                    ..row
                },
                color,
            );
        }
        if let Some(pick) = chosen
            && spot_line(&at[pick]) == k
        {
            paint::fill_rect(surface, row, kit::faded(th.card, look.live, 0.10 * chose_t));
        }
        let no = super::super::super::format::text(format_args!("{no}"));
        let _ = paint::text(
            surface,
            c.x + scaled(&th, 6),
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, th.ink_dim)),
            no.as_str(),
            scaled(&th, 18),
        );
        let _ = diagram::fit(
            surface,
            c.x + scaled(&th, 26),
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, th.ink_soft)),
            words,
            c.right() - c.x - scaled(&th, 30),
        );
    }
    if meet {
        let size = scaled(&th, 9) as f32;
        let y = c.y + scaled(&th, 2) + lh * 3 + lh / 2;
        kit::mark(
            surface,
            (c.right() - scaled(&th, 14)) as f32,
            y as f32 - size / 2.0,
            size,
            kit::Mark::Cross,
            kit::mark_drawn(look),
            th.attention,
        );
    }
    // The marks: a bar at the place with a small tag of its shape over it,
    // and an entry under the file with the name and the line.
    let t = if look.trying || look.at_rest_now() || look.clock_ms == 0 {
        1.0
    } else {
        look.out(0, SHOW_MS + MOVE_MS)
    };
    for (k, (who, name)) in WHO.iter().enumerate() {
        let (from, to, _) = at[k];
        let (a, b) = (spot(&th, r, from), spot(&th, r, to));
        let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let color = who.color(&th);
        paint::fill_rect(
            surface,
            ShellRect {
                x: p.0 as i32,
                y: p.1 as i32 + 1,
                w: 2,
                h: lh - 2,
            },
            color,
        );
        let tg = tag(&th, r, p);
        paint::fill_round_rect(surface, tg, scaled(&th, 3), th.card, 255);
        paint::stroke_round_rect(
            surface,
            tg,
            scaled(&th, 3),
            if on { look.live } else { color },
            if on { 235 } else { 200 },
        );
        diagram::glyph(
            surface,
            tg.x as f32 + tg.w as f32 / 2.0,
            tg.y as f32 + tg.h as f32 / 2.0,
            scaled(&th, 7) as f32,
            who.shape(),
            color,
            1.0,
        );
        let e = entry(&th, r, k);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, e, scaled(&th, 4), th.line, wash);
        }
        let ecy = e.y + e.h / 2;
        diagram::glyph(
            surface,
            (e.x + scaled(&th, 7)) as f32,
            ecy as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            color,
            1.0,
        );
        let line = super::super::super::format::text(format_args!(
            "{name} {} 行",
            LINES[to.0.min(LINES.len() - 1)].0
        ));
        let _ = diagram::fit(
            surface,
            e.x + scaled(&th, 15),
            th.text_top(ecy, 11),
            diagram::note(&th, if on { th.ink } else { th.ink_soft }),
            line.as_str(),
            e.w - scaled(&th, 16),
        );
    }
    let said = |pick: Option<usize>| match pick {
        Some(k) => at[k].2,
        None => match look.state {
            ShellPartStateV1::Running => {
                "ゲストが 40 行から 41 行へ移った（記録が来たときだけ動く）"
            }
            ShellPartStateV1::Done => "41 行を直した。ホストが確かめた",
            ShellPartStateV1::Failed => {
                "ゲストとホストが同じ 41 行を直そうとしている。片方に任せる"
            }
            _ => "印は記録が渡した場所だけ。名前を選ぶと、していることが出ます",
        },
    };
    let style = diagram::note(
        &th,
        if meet && chosen.is_none() {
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

/// The line one's mark stands on.
fn spot_line(place: &((usize, usize), (usize, usize), &str)) -> usize {
    place.1.0
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(look, SHOW_MS + MOVE_MS, false)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let at = places(look.state);
    for k in 0..at.len() {
        out.push(entry(th, r, k));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, WHO.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-cursors",
    group: ShellPartGroupV1::Graphs,
    name: "エージェントの居場所",
    role: "1 つのファイルの行の上に、誰がどこを見ているかを、形の違う印で示し、下に名前と行を並べる。印は記録が渡した行と桁だけに描き、新しい記録が来たときだけ動く。2 者が同じ行を直そうとすると、その行に印を付ける",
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
