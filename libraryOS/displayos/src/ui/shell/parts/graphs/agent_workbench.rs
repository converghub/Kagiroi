//! agent-workbench（作業台）: one piece of work on one bench — its record,
//! the change it made and its terminal — under three tabs. The tab shown is
//! marked by a line under its name as well as by its words. The terminal's
//! last line has a ring while the record says the command runs, and its
//! mark when it ended. A tab is changed by pointer or keyboard; the panes
//! change places eased out.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

const TABS: [&str; 3] = ["記録", "差分", "端末"];

/// The record: the time, the step, what.
const LOG: [(&str, &str, &str); 4] = [
    ("17:02", "調べる", "accept4 を毎秒 約 5,000 回"),
    ("17:03", "頼む", "ホスト側の Claude に版を頼んだ"),
    ("17:05", "受け取る", "9c41e0 · check 合格"),
    ("17:06", "比べる", "複製した VM で accept4 が 0 回"),
];

/// The change: a sign (' ', '-', '+') and the line.
const DIFF: [(char, &str); 4] = [
    (' ', "loop {"),
    ('-', "    if accept4(fd) == EAGAIN { continue }"),
    ('+', "    poll(&[fd], -1)?;"),
    ('+', "    let conn = accept4(fd)?;"),
];

/// The terminal's lines before the last one.
const TERM: [&str; 3] = [
    "$ pkg add displayos 9c41e0",
    "sha256 と署名を照合しました",
    "範囲の中（6 条件）: 自動で入れます",
];

/// The tab shown in `look`, and the one before it while they change.
fn tab(look: &PartLook) -> (usize, Option<usize>, f32) {
    if look.trying {
        let now = usize::from(look.value.saturating_sub(1)).min(2);
        let was = usize::from(look.was.saturating_sub(1)).min(2);
        let t = look.value_out(MOVE_MS);
        return (now, (was != now && t < 1.0).then_some(was), t);
    }
    match look.state {
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            (2, None, 1.0)
        }
        _ => (0, None, 1.0),
    }
}

/// How the terminal's command stands.
fn command(state: ShellPartStateV1) -> (Work, &'static str) {
    match state {
        ShellPartStateV1::Running => (Work::Running, "入れ替えています（displayos）"),
        ShellPartStateV1::Done => (Work::Done, "入れました。再起動はしていません"),
        ShellPartStateV1::Failed => (Work::Failed, "正常の知らせがなく、前の版に戻しました"),
        _ => (Work::Done, "入れました。再起動はしていません"),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

fn tab_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let w = scaled(th, 44);
    ShellRect {
        x: f.body.x + w * at as i32,
        y: f.body.y,
        w,
        h: scaled(th, 18),
    }
}

fn pane(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = tab_rect(th, r, 0).bottom() + scaled(th, 2);
    ShellRect {
        x: f.body.x,
        y: top,
        w: f.body.w,
        h: f.body.bottom() - top,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    diagram::head(surface, f.head, "作業台", "displayos の accept4");
    let (now, was, t) = tab(look);
    for (k, name) in TABS.iter().enumerate() {
        let rect = tab_rect(&th, r, k);
        let (lit, held) = diagram::touch(look, k as u8);
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, rect, scaled(&th, 4), th.line, wash);
        }
        // A tab picked in the sample is outlined as well.
        if look.trying && look.value > 0 && k == now {
            paint::stroke_round_rect(surface, rect, scaled(&th, 4), look.live, (200.0 * t) as u8);
        }
        diagram::fit_center(
            surface,
            rect.x + rect.w / 2,
            th.text_top(rect.y + rect.h / 2, 12),
            diagram::value(&th, if k == now { th.ink } else { th.ink_soft }),
            name,
            rect.w,
        );
    }
    // The line under the tab shown, sliding from the one before.
    let under = |k: usize| tab_rect(&th, r, k);
    let (a, b) = (under(was.unwrap_or(now)), under(now));
    let x = a.x + libm::roundf((b.x - a.x) as f32 * t) as i32;
    paint::fill_rect(
        surface,
        ShellRect {
            x: x + scaled(&th, 8),
            y: b.bottom() - 2,
            w: b.w - scaled(&th, 16),
            h: 2,
        },
        look.live,
    );
    let p = pane(&th, r);
    paint::fill_round_rect(surface, p, scaled(&th, 6), th.card, 255);
    paint::stroke_round_rect(
        surface,
        p,
        scaled(&th, 6),
        th.line,
        diagram::line_alpha(&th),
    );
    // The pane shown, coming in; the one before going.
    if let Some(was) = was {
        draw_pane(surface, p, look, was, 1.0 - t);
    }
    draw_pane(surface, p, look, now, if was.is_some() { t } else { 1.0 });
    let said = match look.state {
        ShellPartStateV1::Running => "端末で入れ替えています。記録と差分は同じ作業のもの",
        ShellPartStateV1::Done => "入れました。差分は 1 ファイル、+2 −1",
        ShellPartStateV1::Failed => "戻しました。差分は残してあるので見直せます",
        _ => "1 つの作業の記録・差分・端末。札で切り替えます",
    };
    diagram::foot(
        surface,
        f.foot,
        None,
        said,
        diagram::note(
            &th,
            if look.state == ShellPartStateV1::Failed {
                th.attention
            } else {
                th.ink_soft
            },
        ),
        1.0,
        look.ground,
    );
}

fn draw_pane(surface: &mut Surface<'_>, p: ShellRect, look: &PartLook, which: usize, s: f32) {
    let th = surface.th;
    if s <= 0.0 {
        return;
    }
    let pad = scaled(&th, 8);
    let line_h = (p.h - pad) / 4;
    let row_y = |k: usize| p.y + pad / 2 + line_h * k as i32 + line_h / 2;
    let fade = |c: Rgb| kit::faded(th.card, c, s);
    match which {
        0 => {
            for (k, (time, step, what)) in LOG.iter().enumerate() {
                let cy = row_y(k);
                let x = p.x + pad;
                let _ = paint::text(
                    surface,
                    x,
                    th.text_top(cy, 11),
                    kit::digits(diagram::note(&th, fade(th.ink_faint))),
                    time,
                    scaled(&th, 34),
                );
                let _ = diagram::fit(
                    surface,
                    x + scaled(&th, 36),
                    th.text_top(cy, 11),
                    diagram::note(&th, fade(th.ink_soft)),
                    step,
                    scaled(&th, 46),
                );
                let _ = diagram::fit(
                    surface,
                    x + scaled(&th, 84),
                    th.text_top(cy, 11),
                    diagram::note(&th, fade(th.ink)),
                    what,
                    p.right() - pad - x - scaled(&th, 84),
                );
            }
        }
        1 => {
            for (k, (sign, line)) in DIFF.iter().enumerate() {
                let cy = row_y(k);
                let (wash, color) = match sign {
                    '-' => (Some(th.attention), th.attention),
                    '+' => (Some(th.ok), th.ok),
                    _ => (None, th.ink_faint),
                };
                if let Some(c) = wash {
                    paint::fill_rect(
                        surface,
                        ShellRect {
                            x: p.x + 1,
                            y: cy - line_h / 2,
                            w: p.w - 2,
                            h: line_h,
                        },
                        kit::faded(th.card, c, 0.10 * s),
                    );
                }
                let mono = |c: Rgb| kit::digits(diagram::note(&th, fade(c)));
                let mut buf = [0u8; 4];
                let _ = paint::text(
                    surface,
                    p.x + pad,
                    th.text_top(cy, 11),
                    mono(color),
                    sign.encode_utf8(&mut buf),
                    scaled(&th, 10),
                );
                let _ = diagram::fit(
                    surface,
                    p.x + pad + scaled(&th, 12),
                    th.text_top(cy, 11),
                    mono(th.ink),
                    line,
                    p.w - pad * 2 - scaled(&th, 12),
                );
            }
        }
        _ => {
            for (k, line) in TERM.iter().enumerate() {
                let cy = row_y(k);
                let _ = diagram::fit(
                    surface,
                    p.x + pad,
                    th.text_top(cy, 11),
                    kit::digits(diagram::note(
                        &th,
                        fade(if k == 0 { th.ink } else { th.ink_soft }),
                    )),
                    line,
                    p.w - pad * 2,
                );
            }
            let (work, last) = command(look.state);
            let cy = row_y(3);
            let size = scaled(&th, 9) as f32;
            let fresh = !look.trying
                && matches!(
                    look.state,
                    ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed
                );
            let s2 = if fresh { s * look.out(0, SHOW_MS) } else { s };
            if s2 > 0.0 {
                diagram::work_mark(
                    surface,
                    (p.x + pad) as f32 + size / 2.0,
                    cy as f32,
                    size,
                    work,
                    look,
                    th.card,
                );
            }
            let _ = diagram::fit(
                surface,
                p.x + pad + scaled(&th, 14),
                th.text_top(cy, 11),
                diagram::note(
                    &th,
                    kit::faded(
                        th.card,
                        if work == Work::Failed {
                            th.attention
                        } else {
                            th.ink
                        },
                        s2,
                    ),
                ),
                last,
                p.w - pad * 2 - scaled(&th, 14),
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(
        look,
        SHOW_MS.max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for k in 0..TABS.len() {
        out.push(tab_rect(th, r, k));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(control) >= TABS.len() {
        return None;
    }
    // The first tab is shown when none was picked; picking the tab picked
    // again takes the pick back.
    let value = u16::from(control) + 1;
    let value = if tried.value == value { 0 } else { value };
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-workbench",
    group: ShellPartGroupV1::Graphs,
    name: "作業台",
    role: "1 つの作業の記録・差分・端末を札で切り替えてまとめる台。見ている札は名前の下の線でも示す。端末の最後の行は、記録がコマンドを動かしていると言う間だけ輪が回り、終わると印になる",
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
