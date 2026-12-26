//! agent-crew（エージェントの顔ぶれ）: who works on Kagiroi now — Claude
//! Code in the guest, Claude on the host, the live-swap supervisor, the
//! package service, the lead on the host and the person — one row each,
//! with the mark of its own shape, what it is doing as its record says and
//! how it stands. A ring turns only on a row whose record says it works.
//! Picking a row says what that one is for and whom it asks.

use super::super::super::layout::ShellRect;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// One member: who, what it is called here, what it is for.
struct Member {
    who: Actor,
    name: &'static str,
    role: &'static str,
}

const CREW: [Member; 6] = [
    Member {
        who: Actor::Guest,
        name: "ゲストの Claude",
        role: "ゲストの中で調べ、直し方を決め、ホストに頼む",
    },
    Member {
        who: Actor::Host,
        name: "ホスト側の Claude",
        role: "頼まれた版をビルドし、検査する（MCP 経由）",
    },
    Member {
        who: Actor::Swapd,
        name: "入れ替えの監督",
        role: "動かしたまま替え、正常を待ち、だめなら戻す",
    },
    Member {
        who: Actor::Pkgd,
        name: "パッケージのサービス",
        role: "署名とハッシュを照合し、世代を作る",
    },
    Member {
        who: Actor::Lead,
        name: "まとめ役（ホスト）",
        role: "ホスト側の担当 8 本に仕事を配り、決めたことを残す",
    },
    Member {
        who: Actor::Me,
        name: "本人",
        role: "範囲の外（カーネル、権限、削除、統合）だけを決める",
    },
];

/// What each member is doing and how it stands in `state`.
fn doing(state: ShellPartStateV1) -> [(&'static str, Work, &'static str); 6] {
    use Work::{Done, Failed, Running, Waiting};
    match state {
        ShellPartStateV1::Running => [
            ("accept4 の回数を数える", Running, "作業中"),
            ("ビルドの頼みを待つ", Waiting, "待機"),
            ("displayos 2.0.0 を見張る", Waiting, "待機"),
            ("世代 43 のまま", Waiting, "待機"),
            ("担当 8 本を見ている", Running, "作業中"),
            ("確認待ち 0 件", Waiting, "待機"),
        ],
        ShellPartStateV1::Done => [
            ("直ったかを確かめた", Done, "済み"),
            ("check 合格を返した", Done, "済み"),
            ("displayos を入れた", Done, "入れた"),
            ("世代 44 を作った", Done, "済み"),
            ("記録を残した", Waiting, "待機"),
            ("自動で入った 1 件", Waiting, "待機"),
        ],
        ShellPartStateV1::Failed => [
            ("戻った版で続ける", Waiting, "待機"),
            ("check 合格を返した", Done, "済み"),
            ("20 秒正常の知らせなし", Failed, "戻した"),
            ("世代 43 に戻した", Done, "済み"),
            ("理由を残した", Waiting, "待機"),
            ("戻った知らせ 1 件", Waiting, "待機"),
        ],
        _ => [
            ("頼みを待っている", Waiting, "待機"),
            ("ビルドの頼みを待つ", Waiting, "待機"),
            ("displayos 2.0.0 を見張る", Waiting, "待機"),
            ("世代 43", Waiting, "待機"),
            ("担当 8 本", Waiting, "待機"),
            ("確認待ち 0 件", Waiting, "待機"),
        ],
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let h = f.body.h / CREW.len() as i32;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: f.body.y + at as i32 * h,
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
    let rows = doing(look.state);
    let working = rows.iter().filter(|(_, w, _)| *w == Work::Running).count();
    let aside = super::super::super::format::text(format_args!("6 者 · 作業中 {working}"));
    diagram::head(surface, f.head, "動いている顔ぶれ", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    let disabled = look.state == ShellPartStateV1::Disabled;
    for (at, member) in CREW.iter().enumerate() {
        let row = row_rect(&th, r, at);
        let (dy, strength) = diagram::appear(&th, look, at);
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (22.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 5), th.line, wash);
        }
        if on {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: row.x,
                    y: row.y + 2,
                    w: scaled(&th, 2),
                    h: row.h - 4,
                },
                kit::faded(look.ground, look.live, chose_t),
            );
        }
        let cy = row.y + row.h / 2 + dy;
        let (what, work, word) = rows[at];
        let faded = |c| kit::faded(look.ground, c, strength * if disabled { 0.55 } else { 1.0 });
        let mark = scaled(&th, 9) as f32;
        diagram::glyph(
            surface,
            (row.x + scaled(&th, 10)) as f32,
            cy as f32,
            mark,
            member.who.shape(),
            member.who.color(&th),
            strength,
        );
        let name_x = row.x + scaled(&th, 20);
        let name_w = scaled(&th, 104);
        let _ = diagram::fit(
            surface,
            name_x,
            th.text_top(cy, 11),
            diagram::note(&th, faded(th.ink)),
            member.name,
            name_w,
        );
        // How it stands, at the right: the ring or mark and a word.
        let status_w = scaled(&th, 58);
        let word_style = diagram::note(
            &th,
            faded(match work {
                Work::Failed => th.attention,
                Work::Running => th.ink,
                _ => th.ink_soft,
            }),
        );
        let ring = scaled(&th, 10) as f32;
        let ring_x = row.right() - status_w + scaled(&th, 6);
        if strength > 0.0 && work != Work::Waiting {
            diagram::work_mark(
                surface,
                ring_x as f32,
                cy as f32,
                ring,
                work,
                look,
                look.ground,
            );
        }
        let _ = diagram::fit(
            surface,
            ring_x + scaled(&th, 10),
            th.text_top(cy, 11),
            word_style,
            word,
            status_w - scaled(&th, 16),
        );
        // What it is doing, between.
        let what_x = name_x + name_w + scaled(&th, 6);
        let _ = diagram::fit(
            surface,
            what_x,
            th.text_top(cy, 11),
            diagram::note(&th, faded(th.ink_faint)),
            what,
            row.right() - status_w - what_x - scaled(&th, 4),
        );
    }
    let said = |at: Option<usize>| match at {
        Some(at) => CREW[at].role,
        None => match look.state {
            ShellPartStateV1::Running => "ゲストの Claude が調べています。ほかは待機",
            ShellPartStateV1::Done => "直って入りました。再起動はしていません",
            ShellPartStateV1::Failed => "監督が新しい版を戻しました。理由は記録にあります",
            ShellPartStateV1::Disabled => "ゲストが止まっています。顔ぶれは前の記録です",
            _ => "行を選ぶと、その役目と頼む先が出ます",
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
    let works = doing(look.state)
        .iter()
        .any(|(_, w, _)| *w == Work::Running);
    diagram::moving(look, diagram::appear_ms(CREW.len()), works)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    for at in 0..CREW.len() {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, CREW.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-crew",
    group: ShellPartGroupV1::Graphs,
    name: "エージェントの顔ぶれ",
    role: "ゲストの Claude、ホスト側の Claude、入れ替えの監督、パッケージのサービス、まとめ役、本人を 1 行ずつ、形の違う印と今していることで並べる。輪は記録が作業中と言う行だけで回る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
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
