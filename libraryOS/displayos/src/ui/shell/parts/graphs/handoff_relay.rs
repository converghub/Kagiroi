//! handoff-relay（引き継ぎの鎖）: one self-improvement passed from hand to
//! hand — the person asks Claude Code in the guest, which hands its
//! evidence to Claude on the host, gets a version back, hands it to the
//! package service, which hands the swap to the supervisor, whose word
//! comes back to the person. The holders stand in a chain; the baton under
//! the one holding the work moves on a spring when the record says it was
//! handed on, the links behind it fill and those ahead stay dashed. A card
//! under the chain says what the holder got and what it did with it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Stroke, Work};

/// A holder: who, its short name, what it got and what it did.
type Holder = (Actor, &'static str, &'static str, &'static str);

const HOLDERS: [Holder; 7] = [
    (
        Actor::Me,
        "本人",
        "—",
        "頼んだ: 待機中に displayos が CPU を使っている。直して",
    ),
    (
        Actor::Guest,
        "ゲスト",
        "頼み 1 件",
        "調べた: accept4 を毎秒 約 5,000 回。戻り値はすべて EAGAIN",
    ),
    (
        Actor::Host,
        "ホスト",
        "証拠 2 件",
        "作った: 版 9c41e0 · ビルド 11.3 秒 · check 合格",
    ),
    (
        Actor::Guest,
        "ゲスト",
        "版 9c41e0",
        "比べた: 複製した VM で accept4 が 0 回",
    ),
    (
        Actor::Pkgd,
        "pkgd",
        "pkg add",
        "照合し、範囲の中（6 条件）と判定した",
    ),
    (
        Actor::Swapd,
        "swapd",
        "入れ替え",
        "動かしたまま替えた · 705 ms で正常",
    ),
    (
        Actor::Me,
        "本人",
        "知らせ",
        "読んだ: 直りました。再起動はしていません",
    ),
];

/// How long the baton takes to settle at its new holder.
const BATON_MS: u64 = 900;

/// Where the baton is in `state`, how the work there stands, and what the
/// card says it is doing.
fn holding(state: ShellPartStateV1) -> (usize, Work, Option<&'static str>) {
    match state {
        ShellPartStateV1::Running => (
            2,
            Work::Running,
            Some("作っている: dev-hotload の capsule をビルド中"),
        ),
        ShellPartStateV1::Done => (6, Work::Done, None),
        ShellPartStateV1::Failed => (
            5,
            Work::Failed,
            Some("3.0.0 は 20 秒、正常を知らせなかった。2.0.0 に戻した"),
        ),
        _ => (6, Work::Waiting, None),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 150))
}

/// The middle of holder `at`.
fn holder_at(th: &ShellThemeV1, r: ShellRect, at: usize) -> (i32, i32) {
    let f = diagram::frame(th, r);
    let step = f.body.w / HOLDERS.len() as i32;
    (
        f.body.x + step * at as i32 + step / 2,
        f.body.y + scaled(th, 12),
    )
}

fn holder_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let step = f.body.w / HOLDERS.len() as i32;
    let (cx, _) = holder_at(th, r, at);
    ShellRect {
        x: cx - step / 2 + 1,
        y: f.body.y,
        w: step - 2,
        h: scaled(th, 42),
    }
}

/// Where the baton stands, in holders.
fn baton(look: &PartLook) -> f32 {
    let (at, _, _) = holding(look.state);
    if look.trying {
        return at as f32;
    }
    let handed = matches!(
        look.state,
        ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed
    );
    if look.at_rest_now() || look.clock_ms == 0 || !handed {
        return at as f32;
    }
    let spring = Spring {
        from: at.saturating_sub(1) as f32,
        speed: 0.0,
        to: at as f32,
        at_ms: 0,
    };
    // Drawn where it goes once it stays within a pixel of it: its last
    // swings would only flip a pixel there and back (`kit::spring_settled`).
    kit::spring_settled(&spring, look.since_ms, HOLDER_PX).0
}

/// About how far apart two holders are, in pixels at the look's normal
/// text size: the baton's spring rests by them.
const HOLDER_PX: f32 = 36.0;

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (holder, work, doing) = holding(look.state);
    let aside = if look.state == ShellPartStateV1::Failed {
        "パネル 3.0.0"
    } else {
        "displayos の accept4"
    };
    diagram::head(surface, f.head, "引き継ぎの鎖", aside);
    let (chosen, chose_t) = diagram::chosen(look);
    let radius = scaled(&th, 9) as f32;
    let at = baton(look);
    let reached = libm::floorf(at + 0.001).max(0.0) as usize;
    // The links: drawn up to the baton, dashed ahead of it.
    for link in 0..HOLDERS.len() - 1 {
        let (x0, y) = holder_at(&th, r, link);
        let (x1, _) = holder_at(&th, r, link + 1);
        let a = (x0 as f32 + radius + 2.0, y as f32);
        let b = (x1 as f32 - radius - 2.0, y as f32);
        let behind = (link + 1) as f32 <= at + 0.001;
        let filling = (at - link as f32).clamp(0.0, 1.0);
        let stroke = if behind || filling > 0.0 {
            let color = if link + 1 == holder && work == Work::Failed {
                th.attention
            } else if work == Work::Waiting {
                th.ink_faint
            } else {
                look.live
            };
            Stroke::strong(color)
        } else {
            Stroke::quiet(&th).dashed()
        };
        if behind || filling > 0.0 {
            diagram::path(surface, &[a, b], Stroke::quiet(&th).dashed().bare(), 1.0);
            diagram::path(surface, &[a, b], stroke, filling);
        } else {
            diagram::path(surface, &[a, b], stroke, 1.0);
        }
    }
    // The baton: a band under the holder, gliding between holders.
    {
        let step = f.body.w as f32 / HOLDERS.len() as f32;
        let cx = f.body.x as f32 + step * at + step / 2.0;
        let w = step - 6.0;
        let y = (f.body.y + scaled(&th, 36)) as f32;
        let color = match work {
            Work::Failed => th.attention,
            Work::Waiting => th.ink_faint,
            _ => look.live,
        };
        paint::line(
            surface,
            (cx - w / 2.0 + 2.0, y),
            (cx + w / 2.0 - 2.0, y),
            scaled(&th, 3) as f32,
            color,
            230,
        );
    }
    // The holders.
    for (k, (who, short, _, _)) in HOLDERS.iter().enumerate() {
        let (cx, cy) = holder_at(&th, r, k);
        let (lit, held) = diagram::touch(look, k as u8);
        let on = chosen == Some(k);
        let reached_it = k <= reached;
        let ground = kit::faded(look.ground, th.card, 1.0);
        paint::fill_circle(surface, cx as f32, cy as f32, radius, ground, 255);
        let wash = diagram::wash(lit, held);
        if wash > 0 {
            paint::fill_circle(surface, cx as f32, cy as f32, radius, th.line, wash);
        }
        let edge = if on {
            look.live
        } else if k == holder && work == Work::Failed {
            th.attention
        } else if reached_it {
            th.ink_faint
        } else {
            th.line
        };
        paint::ring(
            surface,
            cx as f32,
            cy as f32,
            radius,
            if on { 2.0 } else { 1.2 },
            edge,
            if reached_it || on {
                230
            } else {
                diagram::line_alpha(&th)
            },
        );
        let strength = if reached_it || on { 1.0 } else { 0.55 };
        diagram::glyph(
            surface,
            cx as f32,
            cy as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            who.color(&th),
            strength,
        );
        let step = f.body.w / HOLDERS.len() as i32;
        diagram::fit_center(
            surface,
            cx,
            th.text_top(cy + scaled(&th, 17), 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if k == holder || on {
                        th.ink
                    } else {
                        th.ink_soft
                    },
                    strength,
                ),
            ),
            short,
            step - 2,
        );
        if k == holder && work != Work::Waiting && !look.trying {
            let size = scaled(&th, 9) as f32;
            diagram::work_mark(
                surface,
                cx as f32 + radius,
                cy as f32 - radius,
                size,
                work,
                look,
                look.ground,
            );
        }
    }
    // The card: what the holder (or the chosen one) got and did.
    let card = ShellRect {
        x: f.body.x,
        y: f.body.y + scaled(&th, 44),
        w: f.body.w,
        h: f.body.bottom() - f.body.y - scaled(&th, 44),
    };
    paint::fill_round_rect(surface, card, scaled(&th, 6), th.card, 255);
    paint::stroke_round_rect(
        surface,
        card,
        scaled(&th, 6),
        th.line,
        diagram::line_alpha(&th),
    );
    let shown = chosen.unwrap_or(holder);
    let (who, _, got, did) = HOLDERS[shown];
    let line1 = super::super::super::format::text(format_args!(
        "{}. {} · 受け取った: {}",
        shown + 1,
        who.name(),
        got
    ));
    let line2 = if chosen.is_none() {
        doing.unwrap_or(did)
    } else {
        did
    };
    let t = if look.trying {
        chose_t
    } else {
        look.out(0, MOVE_MS)
    };
    let pad = scaled(&th, 8);
    let inner = kit::grown(card, -pad / 2);
    let y1 = card.y + card.h / 3;
    let y2 = card.y + card.h * 2 / 3 + scaled(&th, 1);
    let strength = t.max(0.35);
    let _ = diagram::fit(
        surface,
        card.x + pad,
        th.text_top(y1, 12),
        diagram::value(&th, kit::faded(th.card, th.ink, strength)),
        line1.as_str(),
        inner.w - pad,
    );
    let _ = diagram::fit(
        surface,
        card.x + pad,
        th.text_top(y2, 11),
        diagram::note(
            &th,
            kit::faded(
                th.card,
                if work == Work::Failed && chosen.is_none() {
                    th.attention
                } else {
                    th.ink_soft
                },
                strength,
            ),
        ),
        line2,
        inner.w - pad,
    );
    let foot = match (chosen, look.state) {
        (Some(_), _) => "鎖の輪を選ぶと、受け取ったものと、したことが出ます",
        (None, ShellPartStateV1::Running) => "いまはホスト側の Claude が持っています",
        (None, ShellPartStateV1::Done) => "本人に戻りました。6 回渡して、止まらずに済みました",
        (None, ShellPartStateV1::Failed) => "監督のところで止まり、前の版に戻りました",
        _ => "前の改善の鎖。輪を選ぶと中身が出ます",
    };
    diagram::foot(
        surface,
        f.foot,
        None,
        foot,
        diagram::note(&th, th.ink_faint),
        1.0,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    let works = holding(look.state).1 == Work::Running;
    if !look.trying
        && matches!(
            look.state,
            ShellPartStateV1::Done | ShellPartStateV1::Failed | ShellPartStateV1::Running
        )
        && look.within(BATON_MS)
    {
        return true;
    }
    diagram::moving(look, MOVE_MS, works)
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..HOLDERS.len() {
        out.push(holder_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, HOLDERS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "handoff-relay",
    group: ShellPartGroupV1::Graphs,
    name: "引き継ぎの鎖",
    role: "1 回の自己改善が、本人 → ゲスト → ホスト → ゲスト → pkgd → 監督 → 本人と渡った鎖。今持っている者の下の帯は、記録が渡したと言うときだけばねで移り、下の札が受け取ったものと、したことを言う",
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
