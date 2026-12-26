//! agent-fleet（エージェントの一団）: the VMs agents work in, one tile each
//! — the guests where Claude Code runs, the cloned VMs the host compares
//! on, the one that records — with whose it is, what it is doing as its
//! record says and how it stands. A tile's ring turns only while its
//! record says the VM works; a VM that stopped answering has a cross and
//! says what was done about it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// A VM: its name, whose, what it is for, and what is said of it.
type Vm = (&'static str, Actor, &'static str, &'static str);

const FLEET: [Vm; 6] = [
    (
        "G1",
        Actor::Guest,
        "exec の確認",
        "G1 · 600・4000 バイトの引数が通った",
    ),
    (
        "G2",
        Actor::Guest,
        "HTTPS",
        "G2 · claude doctor が HTTP 200",
    ),
    (
        "複製 A",
        Actor::Host,
        "基準と候補",
        "複製 A · 使っている Kagiroi には触れない",
    ),
    (
        "複製 B",
        Actor::Host,
        "候補 C",
        "複製 B · 候補 C を基準と比べる",
    ),
    (
        "録画",
        Actor::Lane,
        "parts-runs",
        "録画 · CPU、149.7 秒、3,768 回の写し",
    ),
    (
        "live-swap",
        Actor::Swapd,
        "監督の入れ替え",
        "live-swap · 監督とパネルの入れ替えを確認",
    ),
];

/// How each VM stands in `state`, with its word.
fn stands(state: ShellPartStateV1) -> [(Work, &'static str); 6] {
    use Work::{Done, Failed, Running, Waiting};
    let mut out = [
        (Done, "済み"),
        (Done, "済み"),
        (Waiting, "待機"),
        (Waiting, "待機"),
        (Done, "済み"),
        (Done, "済み"),
    ];
    match state {
        ShellPartStateV1::Running => out[2] = (Running, "比べている"),
        ShellPartStateV1::Done => out[2] = (Done, "合格"),
        ShellPartStateV1::Failed => out[3] = (Failed, "応答なし"),
        _ => {}
    }
    out
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

fn tile_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let gap = scaled(th, 5);
    let w = (f.body.w - gap) / 2;
    let h = (f.body.h - gap * 2) / 3;
    ShellRect {
        x: f.body.x + (w + gap) * (at % 2) as i32,
        y: f.body.y + (h + gap) * (at / 2) as i32,
        w,
        h,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let rows = stands(look.state);
    let working = rows.iter().filter(|(w, _)| *w == Work::Running).count();
    let aside = super::super::super::format::text(format_args!("VM 6 台 · 動いている {working}"));
    diagram::head(surface, f.head, "エージェントの一団", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    for (at, (name, who, doing, _)) in FLEET.iter().enumerate() {
        let tile = tile_rect(&th, r, at);
        let (work, word) = rows[at];
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let (dy, s) = diagram::appear(&th, look, at);
        let tile = ShellRect {
            y: tile.y + dy,
            ..tile
        };
        paint::fill_round_rect(
            surface,
            tile,
            scaled(&th, 5),
            kit::faded(look.ground, th.card, s),
            255,
        );
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_round_rect(surface, tile, scaled(&th, 5), th.line, wash);
        }
        let edge = if on {
            (look.live, (235.0 * chose_t.max(0.4)) as u8)
        } else if work == Work::Failed {
            (th.attention, 220)
        } else if work == Work::Running {
            (look.live, 160)
        } else {
            (th.line, diagram::line_alpha(&th))
        };
        paint::stroke_round_rect(
            surface,
            tile,
            scaled(&th, 5),
            edge.0,
            (f32::from(edge.1) * s) as u8,
        );
        let pad = scaled(&th, 6);
        let top = tile.y + tile.h / 3;
        let low = tile.y + tile.h * 2 / 3 + scaled(&th, 1);
        diagram::glyph(
            surface,
            (tile.x + pad + scaled(&th, 4)) as f32,
            top as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            who.color(&th),
            s,
        );
        let x = tile.x + pad + scaled(&th, 12);
        let word_w = scaled(&th, 52);
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(top, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink, s)),
            name,
            tile.right() - pad - word_w - x,
        );
        let mark_w = if work == Work::Waiting {
            0
        } else {
            scaled(&th, 12)
        };
        diagram::fit_right(
            surface,
            tile.right() - pad - mark_w,
            th.text_top(top, 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    match work {
                        Work::Failed => th.attention,
                        Work::Running => th.ink,
                        _ => th.ink_soft,
                    },
                    s,
                ),
            ),
            word,
            word_w - mark_w,
        );
        if work != Work::Waiting {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                (tile.right() - pad) as f32 - size / 2.0,
                top as f32,
                size,
                work,
                look,
                th.card,
            );
        }
        let _ = diagram::fit(
            surface,
            tile.x + pad,
            th.text_top(low, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink_faint, s)),
            doing,
            tile.w - pad * 2,
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => FLEET[c].3,
        None => match look.state {
            ShellPartStateV1::Running => "複製 A で基準と候補を交互に動かしています",
            ShellPartStateV1::Done => "複製 A の比較が合格。候補を Kagiroi に送ります",
            ShellPartStateV1::Failed => "複製 B が 60 秒応答しないので止めました。ほかは続けます",
            _ => "ゲストを何度も起動するのは 1 本まで。タイルを選ぶと中身が出ます",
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
        diagram::appear_ms(FLEET.len()).max(SHOW_MS).max(MOVE_MS),
        look.state == ShellPartStateV1::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..FLEET.len() {
        out.push(tile_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, FLEET.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-fleet",
    group: ShellPartGroupV1::Graphs,
    name: "エージェントの一団",
    role: "エージェントが動く VM（Claude のゲスト、ホストが比べる複製した VM、録画の VM）をタイルで並べ、誰のものか、していること、段階を示す。輪は記録がその VM で作業中と言う間だけ回り、応答しない VM は 戻した印 と対処を書く",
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
