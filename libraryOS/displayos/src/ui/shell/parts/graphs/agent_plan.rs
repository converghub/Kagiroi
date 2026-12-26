//! agent-plan（作業の計画）: the plan Claude Code in the guest wrote for one
//! fix, step by step down a rail, with how long each done step took and
//! where the work stands: done steps have their check, the step at work a
//! ring that turns while the record says it works, the steps ahead are
//! hollow. A bar over them says how many of the steps are done. When a
//! step failed the steps after it are struck as skipped and the plan's new
//! step is written under them.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, MOVE_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// A step: what, how long it took when done, and what is said of it.
type Step = (&'static str, &'static str, &'static str);

const STEPS: [Step; 6] = [
    (
        "回数を数えて原因を絞る",
        "18 秒",
        "displayos が accept4 を毎秒 約 5,000 回。戻り値はすべて EAGAIN",
    ),
    (
        "接続待ちの処理を読む",
        "41 秒",
        "接続が来たかを、待たずに繰り返し確かめている",
    ),
    (
        "直し方とビルドをホストに頼む",
        "1 分 40 秒",
        "接続が来るまで待つ形に。ビルド 11.3 秒、check 合格",
    ),
    (
        "複製した VM で基準と比べる",
        "48 秒",
        "accept4 は 5,000 回から 0 回。フォームまで 2.43 秒と 2.42 秒",
    ),
    (
        "関門を通して入れ替える",
        "0.9 秒",
        "範囲の中（6 条件）。動かしたまま替え、705 ms で正常",
    ),
    (
        "回数が 0 になったかを確かめる",
        "10 秒",
        "accept4 は 0 回。CPU は 0.9 コアから 0.01 コアへ",
    ),
];

/// How each step stands in `state`, and the step the record is at.
fn stands(state: ShellPartStateV1) -> ([Work; 6], Option<usize>, bool) {
    use Work::{Done, Failed, Running, Waiting};
    match state {
        ShellPartStateV1::Running => (
            [Done, Done, Done, Running, Waiting, Waiting],
            Some(3),
            false,
        ),
        ShellPartStateV1::Done => ([Done; 6], Some(5), false),
        ShellPartStateV1::Failed => ([Done, Done, Done, Done, Failed, Waiting], Some(4), true),
        _ => ([Done, Done, Done, Waiting, Waiting, Waiting], None, false),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn bar_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 14)
}

fn step_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + bar_h(th);
    let h = (f.body.bottom() - top) / (STEPS.len() as i32 + 1);
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "作業の計画", "displayos の accept4 を直す");
    let (chosen, chose_t) = diagram::chosen(look);
    let (works, at, replanned) = stands(look.state);
    let done = works.iter().filter(|w| **w == Work::Done).count();
    // How many are done, as a bar that takes its new length.
    let before = stands(look.from.unwrap_or(ShellPartStateV1::Idle))
        .0
        .iter()
        .filter(|w| **w == Work::Done)
        .count();
    let t = if look.trying || look.state == ShellPartStateV1::Idle {
        1.0
    } else {
        look.springy(0, BAR_MS)
    };
    let share = (before as f32 + (done as f32 - before as f32) * t) / STEPS.len() as f32;
    let bar = ShellRect {
        x: f.body.x + scaled(&th, 40),
        y: f.body.y + scaled(&th, 4),
        w: f.body.w - scaled(&th, 40),
        h: scaled(&th, 4),
    };
    paint::fill_round_rect(surface, bar, 2, th.line, 24);
    let fill = libm::roundf(bar.w as f32 * share.clamp(0.0, 1.0)) as i32;
    if fill > 0 {
        paint::fill_round_rect(
            surface,
            ShellRect { w: fill, ..bar },
            2,
            if replanned { th.attention } else { th.ok },
            220,
        );
    }
    let count = super::super::super::format::text(format_args!("{done} / {}", STEPS.len()));
    let _ = paint::text(
        surface,
        f.body.x,
        th.text_top(bar.y + bar.h / 2, 11),
        kit::digits(diagram::note(&th, th.ink_soft)),
        count.as_str(),
        scaled(&th, 38),
    );
    // The rail.
    let rail_x = (f.body.x + scaled(&th, 8)) as f32;
    let first = step_rect(&th, r, 0);
    let last = step_rect(&th, r, STEPS.len() - 1);
    paint::line(
        surface,
        (rail_x, (first.y + first.h / 2) as f32),
        (rail_x, (last.y + last.h / 2) as f32),
        1.2,
        th.line,
        diagram::line_alpha(&th),
    );
    for (k, (what, took, _)) in STEPS.iter().enumerate() {
        let row = step_rect(&th, r, k);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        let (dy, strength) = diagram::appear(&th, look, k);
        let cy = cy + dy;
        let work = works[k];
        let skipped = replanned && k > at.unwrap_or(0);
        let size = scaled(&th, 10) as f32;
        match work {
            Work::Waiting => {
                paint::fill_circle(
                    surface,
                    rail_x,
                    cy as f32,
                    size / 2.0 + 1.0,
                    look.ground,
                    255,
                );
                paint::ring(
                    surface,
                    rail_x,
                    cy as f32,
                    size / 2.0 - 1.0,
                    1.2,
                    th.ink_dim,
                    200,
                );
            }
            Work::Done if Some(k) != at => {
                paint::fill_circle(
                    surface,
                    rail_x,
                    cy as f32,
                    size / 2.0 + 1.0,
                    look.ground,
                    255,
                );
                kit::mark(
                    surface,
                    rail_x - size / 2.0,
                    cy as f32 - size / 2.0,
                    size,
                    kit::Mark::Check,
                    1.0,
                    kit::faded(look.ground, th.ok, strength),
                );
            }
            _ => diagram::work_mark(surface, rail_x, cy as f32, size, work, look, look.ground),
        }
        let ink = if skipped {
            th.ink_dim
        } else if Some(k) == at || on {
            th.ink
        } else if work == Work::Done {
            th.ink_soft
        } else {
            th.ink_faint
        };
        let x = row.x + scaled(&th, 22);
        let took_w = scaled(&th, 58);
        let w = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, ink, strength)),
            what,
            row.right() - took_w - x - scaled(&th, 4),
        );
        if skipped {
            paint::line(
                surface,
                (x as f32, cy as f32 + 0.5),
                ((x + w) as f32, cy as f32 + 0.5),
                1.0,
                th.ink_dim,
                200,
            );
        }
        let took_words = match work {
            Work::Done => took,
            Work::Running => "作業中",
            Work::Failed => "戻した",
            Work::Waiting if skipped => "見送り",
            Work::Waiting => "",
        };
        diagram::fit_right(
            surface,
            row.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            kit::digits(diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if work == Work::Failed {
                        th.attention
                    } else {
                        th.ink_faint
                    },
                    strength,
                ),
            )),
            took_words,
            took_w,
        );
    }
    // Under the steps: the plan's new step after a failure.
    if replanned {
        let row = step_rect(&th, r, STEPS.len());
        let cy = row.y + row.h / 2;
        let s = look.out(diagram::drawn_ms(STEPS.len()), MOVE_MS);
        let x = row.x + scaled(&th, 22);
        diagram::path(
            surface,
            &[
                (rail_x, (cy - row.h) as f32 + scaled(&th, 7) as f32),
                (rail_x, cy as f32),
                ((x - scaled(&th, 4)) as f32, cy as f32),
            ],
            diagram::Stroke::strong(th.attention).dashed(),
            s,
        );
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, th.attention, s)),
            "計画を直す: 戻った版で 2 周目へ",
            row.right() - x,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => STEPS[c].2,
        None => match look.state {
            ShellPartStateV1::Running => "4 段目: 複製した VM で比べています",
            ShellPartStateV1::Done => "6 段を終えました。かかった時間は 3 分 38 秒",
            ShellPartStateV1::Failed => "5 段目で戻りました。計画に 1 段足しました",
            _ => "6 段のうち 3 段が済み。段を選ぶと結果が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if replanned && chosen.is_none() {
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
        BAR_MS.max(diagram::drawn_ms(STEPS.len()) + MOVE_MS),
        stands(look.state).0.contains(&Work::Running),
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..STEPS.len() {
        out.push(step_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, STEPS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-plan",
    group: ShellPartGroupV1::Graphs,
    name: "作業の計画",
    role: "ゲストの Claude が立てた計画の段を縦に並べ、済んだ段は 済みの印 とかかった時間、今の段は輪、先の段は空の丸で示す。上の棒は済んだ段の数。失敗した段のあとは見送りにし、直した段を足す",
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
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
