//! agent-overlap-map（重なりの地図）: which of the host's lanes touch which
//! files, as a grid — a lane a row, a file a column — so that two lanes
//! about to change the same file show before they meet. A filled square is
//! a file changed as a whole, a half one only the lane's own section of it;
//! a column touched by more than one lane is outlined, dashed when each
//! keeps to its own section and solid (with a cross) when they would meet.
//! A lane whose changes are being read has a ring while the record says so.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The files, with what is said of them.
const FILES: [(&str, &str); 5] = [
    ("図", "parts/graphs/ · この組だけが書く"),
    ("会話", "parts/chat/ · 会話の組だけが書く"),
    ("図表", "parts/charts/ · 図表の組だけが書く"),
    (
        "土台",
        "kit.rs と gallery.rs · 土台だけが書く。組は使うだけ",
    ),
    (
        "項目表",
        "PARTS.md · 担当がみな触るが、どれも自分の組の節だけ",
    ),
];

/// How a lane touches a file: not, only its own section, or as a whole.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Touch {
    No,
    Section,
    Whole,
}

const N: Touch = Touch::No;
const S: Touch = Touch::Section;
const W: Touch = Touch::Whole;

/// The lanes and what they touch.
const LANES: [(&str, [Touch; 5]); 5] = [
    ("graphs", [W, N, N, N, S]),
    ("chat", [N, W, N, N, S]),
    ("charts", [N, N, W, N, S]),
    ("kit", [N, N, N, W, S]),
    ("decisions", [N, N, N, N, S]),
];

/// What the grid shows in `state`: how many lanes (the last one may be
/// being read), the lane being read, and whether graphs would change
/// kit.rs too (a real overlap).
fn shown(state: ShellPartStateV1) -> (usize, Option<usize>, bool, Work) {
    match state {
        ShellPartStateV1::Running => (5, Some(4), false, Work::Running),
        ShellPartStateV1::Done => (5, None, false, Work::Done),
        ShellPartStateV1::Failed => (5, None, true, Work::Failed),
        _ => (4, None, false, Work::Waiting),
    }
}

fn touch(state: ShellPartStateV1, lane: usize, file: usize) -> Touch {
    let (_, _, clash, _) = shown(state);
    if clash && lane == 0 && file == 3 {
        return Touch::Whole;
    }
    LANES[lane].1[file]
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn name_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 64)
}

fn column_rect(th: &ShellThemeV1, r: ShellRect, file: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = (f.body.w - name_w(th)) / FILES.len() as i32;
    ShellRect {
        x: f.body.x + name_w(th) + w * file as i32,
        y: f.body.y,
        w,
        h: f.body.h,
    }
}

fn row_y(th: &ShellThemeV1, r: ShellRect, lane: usize) -> i32 {
    let f = diagram::frame(th, r);
    let top = f.body.y + scaled(th, 18);
    let h = (f.body.bottom() - scaled(th, 12) - top) / LANES.len() as i32;
    top + h * lane as i32 + h / 2
}

/// Who touches file `file` in `state`: how many lanes, and whether any
/// touches it whole.
fn overlap(state: ShellPartStateV1, file: usize) -> (usize, bool) {
    let (count, _, _, _) = shown(state);
    let touching: usize = (0..count)
        .filter(|l| touch(state, *l, file) != Touch::No)
        .count();
    let whole = (0..count)
        .filter(|l| touch(state, *l, file) == Touch::Whole)
        .count();
    (touching, whole >= 1 && touching >= 2)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (count, reading, _, work) = shown(look.state);
    let aside = super::super::super::format::text(format_args!("担当 {count} 本"));
    diagram::head(surface, f.head, "重なりの地図", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    // The columns: the file's name, and an outline when it is shared.
    for (k, (name, _)) in FILES.iter().enumerate() {
        let col = column_rect(&th, r, k);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let wash = diagram::wash(lit, held) + if on { (18.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, col, scaled(&th, 4), th.line, wash);
        }
        let (touching, clash) = overlap(look.state, k);
        if touching >= 2 {
            let outline = kit::grown(col, -1);
            if clash {
                paint::stroke_round_rect(surface, outline, scaled(&th, 4), th.attention, 220);
            } else {
                diagram::dashed_rect(surface, outline, th.ink_faint, 200);
            }
        }
        diagram::fit_center(
            surface,
            col.x + col.w / 2,
            th.text_top(f.body.y + scaled(&th, 8), 11),
            kit::digits(diagram::note(
                &th,
                if on || clash { th.ink } else { th.ink_soft },
            )),
            name,
            col.w - 2,
        );
    }
    // The lanes.
    for lane in 0..count {
        let cy = row_y(&th, r, lane);
        let fresh = reading == Some(lane) || (look.state == ShellPartStateV1::Done && lane == 4);
        let s = if fresh && !look.trying {
            look.out(0, SHOW_MS)
        } else {
            1.0
        };
        let mark_w = if reading == Some(lane) {
            scaled(&th, 12)
        } else {
            0
        };
        if mark_w > 0 {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                (f.body.x + size as i32 / 2 + 1) as f32,
                cy as f32,
                size,
                Work::Running,
                look,
                look.ground,
            );
        }
        let _ = diagram::fit(
            surface,
            f.body.x + mark_w,
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink_soft, s))),
            LANES[lane].0,
            name_w(&th) - mark_w - scaled(&th, 4),
        );
        for file in 0..FILES.len() {
            let col = column_rect(&th, r, file);
            let cx = col.x + col.w / 2;
            let side = scaled(&th, 10);
            let cell = ShellRect {
                x: cx - side / 2,
                y: cy - side / 2,
                w: side,
                h: side,
            };
            let at = if fresh && !look.trying {
                look.out(STAGGER_MS * file as u64, SHOW_MS)
            } else {
                1.0
            };
            let (_, clash) = overlap(look.state, file);
            let color = if clash && touch(look.state, lane, file) != Touch::No {
                th.attention
            } else {
                th.ink_soft
            };
            match touch(look.state, lane, file) {
                Touch::No => {
                    paint::fill_circle(
                        surface,
                        cx as f32,
                        cy as f32,
                        1.5,
                        th.ink_dim,
                        (160.0 * at) as u8,
                    );
                }
                Touch::Section => {
                    paint::stroke_round_rect(
                        surface,
                        cell,
                        2,
                        kit::faded(look.ground, color, at),
                        230,
                    );
                    paint::fill_rect(
                        surface,
                        ShellRect {
                            y: cell.y + side / 2,
                            h: side - side / 2,
                            ..cell
                        },
                        kit::faded(look.ground, color, at),
                    );
                }
                Touch::Whole => {
                    paint::fill_round_rect(
                        surface,
                        cell,
                        2,
                        kit::faded(look.ground, color, at),
                        255,
                    );
                }
            }
        }
    }
    // A cross at the foot of the column where two lanes would meet.
    if work == Work::Failed {
        let col = column_rect(&th, r, 3);
        let size = scaled(&th, 9) as f32;
        kit::mark(
            surface,
            (col.x + col.w / 2) as f32 - size / 2.0,
            (col.bottom() - scaled(&th, 2)) as f32 - size,
            size,
            kit::Mark::Cross,
            kit::mark_drawn(look),
            th.attention,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => FILES[c].1,
        None => match look.state {
            ShellPartStateV1::Running => "decisions の変更を読んでいます",
            ShellPartStateV1::Done => "重なりは項目表（PARTS.md）だけ。どれも自分の節で衝突しない",
            ShellPartStateV1::Failed => "graphs が kit.rs も変えると kit と重なる。先に土台へ頼む",
            _ => "■ 全体を変える　▄ 自分の節だけ　· 触らない",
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
        (STAGGER_MS * FILES.len() as u64 + SHOW_MS).max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for k in 0..FILES.len() {
        out.push(column_rect(th, r, k));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, FILES.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-overlap-map",
    group: ShellPartGroupV1::Graphs,
    name: "重なりの地図",
    role: "ホスト側の担当がどのファイルを触るかを、担当の行とファイルの列の升目で示す。全体を変える（塗った升）か自分の節だけ（下半分の升）か。2 本以上が触る列は囲み、節が別なら点線、ぶつかるなら実線と 戻した印",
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
