//! agent-findings（見つけたこと）: what the agents found wrong on Kagiroi,
//! one row each — where, what, how it stands (fixed, being looked into,
//! not started, stopped) and how many pieces of evidence it has — with the
//! evidence of the one in view under the list. Evidence that comes in
//! while a finding is looked into is added as a line, eased in; the ring
//! turns only on the finding the record says is being looked into.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// A finding: where, what, its evidence (up to three).
type Finding = (&'static str, &'static str, [&'static str; 3]);

const FINDINGS: [Finding; 4] = [
    (
        "displayos",
        "待機中に accept4 を毎秒 約 5,000 回",
        [
            "回数: 直近 10 秒、戻り値はすべて EAGAIN",
            "処理: 接続が来たかを待たずに確かめ続ける",
            "直した: 待つ形に。0.9 コアから 0.01 コアへ",
        ],
    ),
    (
        "NetworkOS",
        "IPv6 の接続を 6 秒待ち続ける",
        [
            "QEMU の ICMPv6 到達不能を読まず SYN を送り直す",
            "直した: b25cd1a。claude doctor が HTTP 200",
            "",
        ],
    ),
    (
        "rootfs",
        "perl が空のファイル（0 バイト）",
        [
            "ls -l /usr/bin/perl が 0 バイト",
            "取り出しの手順で中身が落ちている",
            "直した: 束から組み直し、sha256 が一致",
        ],
    ),
    (
        "端末",
        "Ctrl+R の履歴検索で文字が出ない",
        ["12-01 に観測。検索の文字が表示されない", "", ""],
    ),
];

/// How each finding stands in `state`, how many pieces of evidence it has,
/// and the one in view.
fn stands(state: ShellPartStateV1) -> ([(Work, usize); 4], usize) {
    use Work::{Done, Failed, Running, Waiting};
    match state {
        ShellPartStateV1::Running => ([(Done, 3), (Done, 2), (Running, 2), (Waiting, 1)], 2),
        ShellPartStateV1::Done => ([(Done, 3), (Done, 2), (Done, 3), (Waiting, 1)], 2),
        ShellPartStateV1::Failed => ([(Done, 3), (Done, 2), (Failed, 2), (Waiting, 1)], 2),
        _ => ([(Done, 3), (Done, 2), (Waiting, 1), (Waiting, 1)], 0),
    }
}

/// What the evidence count was before the change (only the one in view
/// changes).
fn before(state: ShellPartStateV1) -> usize {
    match state {
        ShellPartStateV1::Running => 1,
        ShellPartStateV1::Done => 2,
        _ => stands(state).0[stands(state).1].1,
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 186))
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let h = scaled(th, 17);
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: f.body.y + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

fn panel(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = row_rect(th, r, FINDINGS.len()).y + scaled(th, 4);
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
    let (rows, focus) = stands(look.state);
    let fixed = rows.iter().filter(|(w, _)| *w == Work::Done).count();
    let aside = super::super::super::format::text(format_args!("4 件 · 直した {fixed}"));
    diagram::head(surface, f.head, "見つけたこと", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    let shown = chosen.unwrap_or(focus);
    for (at, (place, what, _)) in FINDINGS.iter().enumerate() {
        let row = row_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held)
            + if on {
                (20.0 * chose_t) as u8
            } else if chosen.is_none() && at == focus && look.state != ShellPartStateV1::Idle {
                12
            } else {
                0
            };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        let (_, s) = diagram::appear(&th, look, at);
        let (work, evidence) = rows[at];
        let size = scaled(&th, 9) as f32;
        let mx = (row.x + scaled(&th, 9)) as f32;
        match work {
            Work::Waiting => paint::ring(
                surface,
                mx,
                cy as f32,
                size / 2.0 - 1.0,
                1.2,
                th.ink_dim,
                200,
            ),
            Work::Done if at != focus || look.state == ShellPartStateV1::Idle => kit::mark(
                surface,
                mx - size / 2.0,
                cy as f32 - size / 2.0,
                size,
                kit::Mark::Check,
                1.0,
                kit::faded(look.ground, th.ok, s),
            ),
            _ => diagram::work_mark(surface, mx, cy as f32, size, work, look, look.ground),
        }
        let x = row.x + scaled(&th, 20);
        let place_w = scaled(&th, 58);
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, kit::faded(look.ground, th.ink_faint, s))),
            place,
            place_w - scaled(&th, 4),
        );
        let count = super::super::super::format::text(format_args!("証拠 {evidence}"));
        let count_w = scaled(&th, 40);
        let _ = diagram::fit(
            surface,
            x + place_w,
            th.text_top(cy, 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if work == Work::Done {
                        th.ink_soft
                    } else {
                        th.ink
                    },
                    s,
                ),
            ),
            what,
            row.right() - count_w - x - place_w - scaled(&th, 4),
        );
        diagram::fit_right(
            surface,
            row.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink_faint, s)),
            count.as_str(),
            count_w,
        );
    }
    // The evidence of the one in view.
    let p = panel(&th, r);
    paint::fill_round_rect(surface, p, scaled(&th, 6), th.card, 255);
    paint::stroke_round_rect(
        surface,
        p,
        scaled(&th, 6),
        th.line,
        diagram::line_alpha(&th),
    );
    let (_, now) = rows[shown];
    let was = if chosen.is_none() && !look.trying {
        before(look.state)
    } else {
        now
    };
    let line_h = (p.h - scaled(&th, 6)) / 3;
    for (k, words) in FINDINGS[shown].2.iter().enumerate().take(now) {
        if words.is_empty() {
            continue;
        }
        let new = k >= was;
        let (dy, s) = if new && !look.at_rest_now() && look.clock_ms != 0 {
            let t = look.out(0, SHOW_MS);
            (libm::roundf((1.0 - t) * scaled(&th, 6) as f32) as i32, t)
        } else {
            (0, 1.0)
        };
        let cy = p.y + scaled(&th, 3) + line_h * k as i32 + line_h / 2 + dy;
        let no = super::super::super::format::text(format_args!("{}", k + 1));
        let x = p.x + scaled(&th, 8);
        paint::ring(
            surface,
            (x + scaled(&th, 4)) as f32,
            cy as f32,
            scaled(&th, 5) as f32,
            1.0,
            th.ink_faint,
            (200.0 * s) as u8,
        );
        diagram::fit_center(
            surface,
            x + scaled(&th, 4),
            th.text_top(cy, 11),
            kit::digits(diagram::note(&th, kit::faded(th.card, th.ink_soft, s))),
            no.as_str(),
            scaled(&th, 10),
        );
        let failed_line = rows[shown].0 == Work::Failed && k + 1 == now;
        let _ = diagram::fit(
            surface,
            x + scaled(&th, 14),
            th.text_top(cy, 11),
            diagram::note(
                &th,
                kit::faded(th.card, if failed_line { th.attention } else { th.ink }, s),
            ),
            words,
            p.right() - x - scaled(&th, 20),
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => match rows[c].0 {
            Work::Done => "直した。証拠は上の欄に、見た順に並びます",
            Work::Running => "調べています。証拠が増えると行が足されます",
            Work::Failed => "止めた。原因が分からず、証拠つきで報告",
            Work::Waiting => "まだ手を付けていません",
        },
        None => match look.state {
            ShellPartStateV1::Running => "perl を調べています。証拠が 1 件増えました",
            ShellPartStateV1::Done => "perl を直しました（束から組み直し）",
            ShellPartStateV1::Failed => "perl は再現しなくなり、原因が分からないまま止めた",
            _ => "見つけた順。行を選ぶと、その証拠が下に出ます",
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
        SHOW_MS.max(MOVE_MS).max(diagram::appear_ms(FINDINGS.len())),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..FINDINGS.len() {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, FINDINGS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-findings",
    group: ShellPartGroupV1::Graphs,
    name: "見つけたこと",
    role: "エージェントが見つけた不具合を 1 行ずつ（場所、中身、直した・調べ中・未着手・止めた、証拠の数）並べ、選んだものの証拠を下の欄に見た順で出す。調べ中に証拠が増えると行が足される",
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
