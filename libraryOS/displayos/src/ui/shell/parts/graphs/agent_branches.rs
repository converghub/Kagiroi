//! agent-branches（試した案の枝）: the generations of the system as a graph
//! of branches, newest at the top. Going back to a generation and on from
//! there splits the history: the generation left behind stays on a side
//! branch, dashed, with why it was taken back. The one in effect is the
//! filled dot marked 今. A generation on trial is hollow with a turning ring
//! while the supervisor waits for its word of health; it becomes the one in
//! effect, or a side branch with a cross.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// A generation: its number, what it put in, its parent (by number), the
/// branch it is on (0: the one in effect goes down it), how it stands,
/// and what is said of it.
#[derive(Clone, Copy)]
struct Gen {
    no: u16,
    what: &'static str,
    parent: Option<u16>,
    lane: usize,
    work: Work,
    said: &'static str,
}

const fn generation(
    no: u16,
    what: &'static str,
    parent: Option<u16>,
    lane: usize,
    work: Work,
    said: &'static str,
) -> Gen {
    Gen {
        no,
        what,
        parent,
        lane,
        work,
        said,
    }
}

const G40: Gen = generation(
    40,
    "chromium を入れた",
    None,
    0,
    Work::Done,
    "40 · chromium · 置き場だけから組んだ像で 2 回中 2 回",
);
const G41: Gen = generation(
    41,
    "claude-code を更新",
    Some(40),
    0,
    Work::Done,
    "41 · claude-code · ゲストの中の Claude Code",
);
const G42: Gen = generation(
    42,
    "パネル 2.0.0",
    Some(41),
    0,
    Work::Done,
    "42 · live-swap-panel 2.0.0 · applied、705 ms で正常",
);
const G43: Gen = generation(
    43,
    "パネル 3.0.0 · 戻した",
    Some(42),
    1,
    Work::Failed,
    "43 · 3.0.0 は 20 秒正常を知らせず戻した。履歴に残る",
);
const G44: Gen = generation(
    44,
    "ripgrep を入れた",
    Some(42),
    0,
    Work::Done,
    "44 · 42 から進めた枝。43 は脇の枝に残る",
);

/// The generations shown in `state`, newest first, and the one in effect.
fn gens(state: ShellPartStateV1) -> ([Gen; 6], usize, u16) {
    match state {
        ShellPartStateV1::Running => (
            [
                generation(
                    45,
                    "displayos 9c41e0 · 試用",
                    Some(44),
                    0,
                    Work::Running,
                    "45 · 試用中。正常の知らせを待っています",
                ),
                G44,
                G43,
                G42,
                G41,
                G40,
            ],
            6,
            44,
        ),
        ShellPartStateV1::Done => (
            [
                generation(
                    45,
                    "displayos 9c41e0",
                    Some(44),
                    0,
                    Work::Done,
                    "45 · displayos 9c41e0 · 自動で入れた（範囲の中）",
                ),
                G44,
                G43,
                G42,
                G41,
                G40,
            ],
            6,
            45,
        ),
        ShellPartStateV1::Failed => (
            [
                generation(
                    45,
                    "displayos 9c41e0 · 戻した",
                    Some(44),
                    1,
                    Work::Failed,
                    "45 · 正常の知らせなし。44 に戻した",
                ),
                G44,
                G43,
                G42,
                G41,
                G40,
            ],
            6,
            44,
        ),
        _ => ([G44, G43, G42, G41, G40, G40], 5, 44),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let h = f.body.h / 6;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: f.body.y + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

fn lane_x(th: &ShellThemeV1, r: ShellRect, lane: usize) -> f32 {
    let f = diagram::frame(th, r);
    (f.body.x + scaled(th, 30) + scaled(th, 14) * lane as i32) as f32
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (list, count, current) = gens(look.state);
    let aside = super::super::super::format::text(format_args!("今の世代 {current}"));
    diagram::head(surface, f.head, "試した案の枝", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    let cy_of = |at: usize| {
        let row = row_rect(&th, r, at);
        (row.y + row.h / 2) as f32
    };
    let row_of = |no: u16| list[..count].iter().position(|g| g.no == no);
    // The lines: from each generation down to its parent.
    for (at, g) in list[..count].iter().enumerate().rev() {
        let Some(parent) = g.parent.and_then(row_of) else {
            continue;
        };
        let p = &list[parent];
        let (x0, y0) = (lane_x(&th, r, p.lane), cy_of(parent));
        let (x1, y1) = (lane_x(&th, r, g.lane), cy_of(at));
        let side = g.lane != 0;
        let stroke = match g.work {
            Work::Failed => diagram::Stroke::strong(th.attention).dashed().faded(0.7),
            Work::Running => diagram::Stroke::strong(look.live).dashed(),
            _ if g.no == current || g.no < current => diagram::Stroke {
                color: th.ink_faint,
                alpha: 220,
                thick: 1.6,
                dashed: false,
                arrow: false,
            },
            _ => diagram::Stroke::quiet(&th),
        };
        let points: &[(f32, f32)] = if side {
            // Out to the side branch just above the parent, then up.
            &[(x0, y0), (x1, y0 - scaled(&th, 8) as f32), (x1, y1)]
        } else {
            &[(x0, y0), (x1, y1)]
        };
        diagram::path(
            surface,
            points,
            stroke.bare(),
            diagram::drawn(look, count - at),
        );
    }
    for (at, g) in list[..count].iter().enumerate() {
        let row = row_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        let (_, s) = diagram::appear(&th, look, at);
        let x = lane_x(&th, r, g.lane);
        let radius = scaled(&th, 4) as f32;
        paint::fill_circle(surface, x, cy as f32, radius + 2.0, look.ground, 255);
        let is_current = g.no == current;
        match g.work {
            Work::Done if is_current => {
                paint::fill_circle(
                    surface,
                    x,
                    cy as f32,
                    radius + 1.0,
                    kit::faded(look.ground, look.live, s),
                    255,
                );
            }
            Work::Done => paint::fill_circle(
                surface,
                x,
                cy as f32,
                radius,
                kit::faded(look.ground, th.ink_soft, s),
                255,
            ),
            _ => {}
        }
        if matches!(g.work, Work::Running | Work::Failed) {
            diagram::work_mark(
                surface,
                x,
                cy as f32,
                radius * 2.4,
                g.work,
                look,
                look.ground,
            );
        }
        // The generation's number, then what it put in.
        let no = super::super::super::format::text(format_args!("{}", g.no));
        let _ = paint::text(
            surface,
            row.x + scaled(&th, 4),
            th.text_top(cy, 11),
            kit::digits(diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if is_current { th.ink } else { th.ink_faint },
                    s,
                ),
            )),
            no.as_str(),
            scaled(&th, 20),
        );
        let text_x = (lane_x(&th, r, 1) as i32) + scaled(&th, 14);
        let ink = match g.work {
            Work::Failed => th.ink_faint,
            _ if is_current || on => th.ink,
            _ => th.ink_soft,
        };
        let tag_w = if is_current { scaled(&th, 22) } else { 0 };
        let w = diagram::fit(
            surface,
            text_x,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, ink, s)),
            g.what,
            row.right() - text_x - tag_w - scaled(&th, 6),
        );
        if is_current {
            let tag = ShellRect {
                x: text_x + w + scaled(&th, 6),
                y: cy - scaled(&th, 7),
                w: scaled(&th, 18),
                h: scaled(&th, 14),
            };
            if tag.right() <= row.right() {
                paint::stroke_round_rect(
                    surface,
                    tag,
                    scaled(&th, 4),
                    look.live,
                    (200.0 * s) as u8,
                );
                diagram::fit_center(
                    surface,
                    tag.x + tag.w / 2,
                    th.text_top(cy, 11),
                    diagram::note(&th, kit::faded(look.ground, th.ink, s)),
                    "今",
                    tag.w,
                );
            }
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => list[c.min(count - 1)].said,
        None => match look.state {
            ShellPartStateV1::Running => "45 を試用しています。今の世代は 44 のまま",
            ShellPartStateV1::Done => "45 が今の世代になりました。再起動はしていません",
            ShellPartStateV1::Failed => "45 は脇の枝に。今の世代は 44 に戻りました",
            _ => "42 に戻して進めたので、43 は脇の枝に残っています",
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
    diagram::moving(
        look,
        diagram::drawn_ms(6).max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let (_, count, _) = gens(look.state);
    for at in 0..count {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, gens(tried.state).1, now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-branches",
    group: ShellPartGroupV1::Graphs,
    name: "試した案の枝",
    role: "世代を新しい順に枝の図で並べる。前の世代に戻して進めると履歴が枝分かれし、戻した世代は理由つきで脇の点線の枝に残る。試用中の世代は空の丸に輪、終わると今の世代か、戻した印 の脇の枝になる",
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
