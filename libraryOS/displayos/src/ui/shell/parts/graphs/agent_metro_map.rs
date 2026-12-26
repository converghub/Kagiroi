//! agent-metro-map（作業の路線図）: the flow of self-improvement drawn as
//! two lines of a metro — the improvement line from looking into it to
//! making sure, and the package line from arrival to a new generation —
//! that meet at one station, where the gate of the one is the verdict of
//! the other. The lines are told apart by their kind (solid and dashed)
//! and their names, not by color alone. The token stands at the station
//! the record is at; its ring turns while that station works.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The improvement line's stations, and what each is.
const LINE_A: [(&str, &str); 7] = [
    ("調べる", "調べる · 回数と KLog2 を動かしたまま見る"),
    ("頼む", "頼む · 証拠を付けてホスト側の Claude へ"),
    ("作る", "作る · ホストでビルド（11.3 秒）と check"),
    ("比べる", "比べる · 複製した VM で基準と交互に"),
    ("関門", "関門 · 乗り換え。pkg 線の「判定」と同じ駅"),
    ("入れ替え", "入れ替え · 監督が動かしたまま替える"),
    ("確かめる", "確かめる · 直ったかを見て本人に知らせる"),
];

/// The package line's own stations (the third is the gate), at which
/// stations of the improvement line they stand across, and the line.
const LINE_B: [(&str, f32); 3] = [("届いた", 1.0), ("照合", 2.6), ("世代", 5.3)];
const LINE_B_SAID: &str = "pkg 線 · 届いた → 照合 → 判定（関門）→ 世代に追加";

/// Where the token is in `state` and how that station stands.
fn token(state: ShellPartStateV1) -> (usize, Work) {
    match state {
        ShellPartStateV1::Running => (3, Work::Running),
        ShellPartStateV1::Done => (6, Work::Done),
        ShellPartStateV1::Failed => (5, Work::Failed),
        _ => (0, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

/// Line A's height, line B's, and where station `k` of line A stands.
fn geometry(th: &ShellThemeV1, r: ShellRect) -> (f32, f32, f32, f32) {
    let f = diagram::frame(th, r);
    let left = (f.body.x + scaled(th, 26)) as f32;
    let step = (f.body.w - scaled(th, 26) - scaled(th, 22)) as f32 / 6.0;
    let ya = (f.body.y + scaled(th, 34)) as f32;
    let yb = (f.body.y + scaled(th, 82)) as f32;
    (left, step, ya, yb)
}

fn station(th: &ShellThemeV1, r: ShellRect, k: f32) -> (f32, f32) {
    let (left, step, ya, _) = geometry(th, r);
    (left + step * k, ya)
}

fn label_rect(th: &ShellThemeV1, r: ShellRect, k: usize) -> ShellRect {
    let (x, y) = station(th, r, k as f32);
    let w = scaled(th, 44);
    let h = scaled(th, 14);
    let above = k % 2 == 0;
    ShellRect {
        x: x as i32 - w / 2,
        y: if above {
            y as i32 - scaled(th, 10) - h
        } else {
            y as i32 + scaled(th, 10)
        },
        w,
        h,
    }
}

fn line_b_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    let (_, _, _, yb) = geometry(th, r);
    ShellRect {
        x: f.body.x,
        y: yb as i32 - scaled(th, 7),
        w: scaled(th, 24),
        h: scaled(th, 14),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "作業の路線図", "改善線 · pkg 線");
    let (chosen, chose_t) = diagram::chosen(look);
    let b_chosen = chosen == Some(LINE_A.len());
    let (at, work) = token(look.state);
    let (left, step, ya, yb) = geometry(&th, r);
    let thick = scaled(&th, 4) as f32;
    let drawn = diagram::drawn(look, 0);
    let a_color: Rgb = look.live;
    let b_color: Rgb = th.brand_low;
    // Line A: solid; past the token it is the color of how the run went.
    let a_end = left + step * 6.0;
    paint::line(
        surface,
        (left, ya),
        (left + (a_end - left) * drawn, ya),
        thick,
        a_color,
        120,
    );
    if work != Work::Waiting {
        let past = left + step * at as f32;
        let color = diagram::work_color(&th, work, look.live);
        paint::line(
            surface,
            (left, ya),
            (left + (past - left) * drawn, ya),
            thick,
            color,
            235,
        );
    }
    // Line B: dashed, rising to the gate and down again.
    // Up into the gate and down out of it a little apart, between the
    // names of the stations round it.
    let gx = left + step * 4.0;
    let apart = scaled(&th, 5) as f32;
    let b_pts = [
        (left + step * 0.4, yb),
        (gx - apart, yb),
        (gx - apart, ya),
        (gx + apart, ya),
        (gx + apart, yb),
        (left + step * 6.0, yb),
    ];
    let b_alpha = if b_chosen { 235 } else { 170 };
    diagram::path(
        surface,
        &b_pts,
        diagram::Stroke {
            color: b_color,
            alpha: b_alpha,
            thick,
            dashed: true,
            arrow: false,
        },
        diagram::drawn(look, 2),
    );
    // Line names at their starts.
    let _ = paint::text(
        surface,
        f.body.x,
        th.text_top(ya as i32, 11),
        diagram::note(&th, th.ink_soft),
        "改善",
        scaled(&th, 24),
    );
    let lb = line_b_rect(&th, r);
    let (lit, held) = diagram::touch(look, LINE_A.len() as u8);
    let wash = diagram::wash(lit, held);
    if wash > 0 || b_chosen {
        paint::fill_round_rect(
            surface,
            kit::grown(lb, 1),
            scaled(&th, 3),
            th.line,
            wash.max(20),
        );
    }
    let _ = paint::text(
        surface,
        lb.x,
        th.text_top(yb as i32, 11),
        diagram::note(&th, if b_chosen { th.ink } else { th.ink_soft }),
        "pkg",
        lb.w,
    );
    // Line B's own stations.
    for (k, (name, across)) in LINE_B.iter().enumerate() {
        let x = left + step * across;
        let radius = scaled(&th, 4) as f32;
        paint::fill_circle(surface, x, yb, radius + 1.5, th.card, 255);
        paint::ring(surface, x, yb, radius, 1.6, b_color, 235);
        let (_, s) = diagram::appear(&th, look, k + 2);
        diagram::fit_center(
            surface,
            x as i32,
            th.text_top(yb as i32 + scaled(&th, 15), 11),
            diagram::note(&th, kit::faded(look.ground, th.ink_soft, s)),
            name,
            scaled(&th, 44),
        );
    }
    // Line A's stations; the gate is the interchange.
    for (k, (name, _)) in LINE_A.iter().enumerate() {
        let (x, y) = station(&th, r, k as f32);
        let radius = scaled(&th, 4) as f32;
        if k == 4 {
            let w = scaled(&th, 16) as f32;
            let rect = ShellRect {
                x: (x - w / 2.0) as i32,
                y: (y - radius - 2.0) as i32,
                w: w as i32,
                h: (radius * 2.0 + 4.0) as i32,
            };
            paint::fill_round_rect(surface, rect, rect.h / 2, th.card, 255);
            paint::stroke_round_rect(surface, rect, rect.h / 2, th.ink, 230);
        } else {
            paint::fill_circle(surface, x, y, radius + 1.5, th.card, 255);
            paint::ring(surface, x, y, radius, 1.6, th.ink_soft, 235);
        }
        let label = label_rect(&th, r, k);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, label, scaled(&th, 3), th.line, wash);
        }
        let (_, s) = diagram::appear(&th, look, k);
        diagram::fit_center(
            surface,
            label.x + label.w / 2,
            th.text_top(label.y + label.h / 2, 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if on || (k == at && work != Work::Waiting) {
                        th.ink
                    } else {
                        th.ink_soft
                    },
                    s,
                ),
            ),
            name,
            label.w,
        );
    }
    // The token.
    if work != Work::Waiting {
        let (x, y) = station(&th, r, at as f32);
        diagram::work_mark(
            surface,
            x,
            y,
            scaled(&th, 12) as f32,
            work,
            look,
            look.ground,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) if c < LINE_A.len() => LINE_A[c].1,
        Some(_) => LINE_B_SAID,
        None => match look.state {
            ShellPartStateV1::Running => "比べる駅にいます。複製した VM で測っています",
            ShellPartStateV1::Done => "確かめる駅に着きました。直っていました",
            ShellPartStateV1::Failed => "入れ替え駅で止まり、前の版に戻りました",
            _ => "関門で pkg 線に乗り換えます。駅を選ぶと中身が出ます",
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
        diagram::drawn_ms(4)
            .max(diagram::appear_ms(LINE_A.len()))
            .max(MOVE_MS),
        token(look.state).1 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for k in 0..LINE_A.len() {
        out.push(label_rect(th, r, k));
    }
    out.push(line_b_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, LINE_A.len() + 1, now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-metro-map",
    group: ShellPartGroupV1::Graphs,
    name: "作業の路線図",
    role: "自己改善の流れを、改善線（調べる → 確かめる）と pkg 線（届いた → 世代）の路線図に描く。関門が乗り換えの駅。線は実線と点線と名前で見分け、印は記録のいる駅に立ち、その駅が作業中の間だけ輪が回る",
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
