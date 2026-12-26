//! case-model（失敗の記録）: one problem kept in a fixed form — the
//! symptom, the cause, the fix, the test that keeps it from coming back,
//! and where it is recorded — so that the next agent finds it. A field
//! still missing is marked and says what is missing. Tabs pick a case;
//! kept, the fields come in one after another.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const FIELDS: [&str; 5] = ["症状", "原因", "直し方", "防ぐ試験", "出どころ"];
/// The cases: their tab, and each field (`None`: still missing, with what
/// is missing).
const CASES: [(&str, [(&str, bool); 5]); 2] = [
    (
        "HTTPS が止まる",
        [
            ("Claude Code の HTTPS が接続のあと止まる", true),
            ("NetworkOS が ICMPv6 の到達不能を読まない", true),
            ("SYN の接続をすぐ失敗させる（b25cd1a）", true),
            ("到達不能を受けたら接続が失敗する試験", true),
            ("調査の記録 12-08", true),
        ],
    ),
    (
        "perl が空になる",
        [
            ("rootfs の perl と perlbug が空のファイル", true),
            ("ハードリンクを展開するときに中身を失う", true),
            ("作るときに同じ中身の通常のファイルにする", true),
            ("まだ無い。今の作り方の持ち主が足す", false),
            ("作業の記録 12-08", true),
        ],
    ),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 16)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        scaled(th, 24) + row_h(th) * FIELDS.len() as i32 + scaled(th, 4),
    )
}

fn tab_rects(th: &ShellThemeV1, r: ShellRect, right: i32) -> [ShellRect; 2] {
    let style = th.text(12, th.ink);
    let gap = scaled(th, 14);
    let mut x = r.x;
    core::array::from_fn(|at| {
        let w = (paint::measure(CASES[at].0, style) + scaled(th, 4)).min(right - x);
        let rect = ShellRect {
            x,
            y: r.y,
            w,
            h: scaled(th, 22),
        };
        x += w + gap;
        rect
    })
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1, case: usize) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Done => t("記録した", th.ok, Some(kit::Mark::Check)),
        _ if CASES[case].1.iter().any(|f| !f.1) => t("欠けた欄 1", th.attention, None),
        _ => t("5 欄そろう", th.ink_soft, None),
    }
}

fn shown(look: &PartLook) -> usize {
    if look.trying {
        usize::from(look.value).min(1)
    } else if look.state == ShellPartStateV1::Failed {
        1
    } else {
        0
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let case = shown(look);
    let now = tag(&th, look.state, case);
    let tw = common::tag_w(&th, &now);
    let cy = r.y + scaled(&th, 9);
    let before = look.from.map(|from| tag(&th, from, case));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    for (at, t) in tab_rects(&th, r, r.right() - tw - scaled(&th, 10))
        .iter()
        .enumerate()
    {
        let on = at == case;
        let (lit, _) = if look.trying {
            common::touch(look, at as u8)
        } else {
            (0.0, false)
        };
        let ink = if on {
            th.ink
        } else {
            paint::mix(th.ink_faint, th.ink, lit)
        };
        let style = th.text(12, ink);
        let _ = common::text_fit(
            surface,
            t.x + scaled(&th, 2),
            th.text_top(cy, 12),
            if on { style.semibold() } else { style },
            CASES[at].0,
            t.w - scaled(&th, 2),
        );
        if on {
            paint::fill_rect(
                surface,
                ShellRect {
                    x: t.x,
                    y: t.bottom() - scaled(&th, 3),
                    w: t.w,
                    h: 2,
                },
                look.live,
            );
        }
    }
    let since = if look.trying {
        if look.clock_ms == 0 {
            REST
        } else {
            look.value_since_ms
        }
    } else if look.state == ShellPartStateV1::Done && look.clock_ms != 0 {
        look.since_ms
    } else {
        REST
    };
    let rh = row_h(&th);
    let top = r.y + scaled(&th, 24);
    let label_w = scaled(&th, 62);
    for (at, (name, (words, there))) in FIELDS.iter().zip(CASES[case].1.iter()).enumerate() {
        let (dy, s) = common::coming(&th, look, since, at);
        let y = top + at as i32 * rh + dy;
        let rcy = y + rh / 2;
        let _ = paint::text(
            surface,
            r.x,
            th.text_top(rcy, 11),
            th.text(11, kit::faded(look.ground, th.ink_faint, s)),
            name,
            label_w - scaled(&th, 4),
        );
        let mut x = r.x + label_w;
        if !there {
            common::stand_mark(
                surface,
                (x + scaled(&th, 5)) as f32,
                rcy as f32,
                scaled(&th, 9) as f32,
                Stand::Waits,
                look,
                1.0,
            );
            x += scaled(&th, 14);
        }
        let ink = if *there { th.ink } else { th.attention };
        let style = th.text(12, kit::faded(look.ground, ink, s));
        let style = if at == 1 && *there {
            style.semibold()
        } else {
            style
        };
        let _ = common::text_fit(
            surface,
            x,
            th.text_top(rcy, 12),
            style,
            words,
            r.right() - x,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    let rows = common::coming_ms(FIELDS.len());
    if look.trying {
        return look.value_within(rows);
    }
    match look.state {
        ShellPartStateV1::Done => look.within(rows.max(kit::MARK_MS).max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let tw = scaled(th, 96);
    for t in tab_rects(th, r, r.right() - tw) {
        out.push(t);
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control);
    if tried.value == value {
        return None;
    }
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "case-model",
    group: ShellPartGroupV1::Decisions,
    name: "失敗の記録",
    role: "問題の一件を、症状・原因・直し方・防ぐ試験・出どころの決まった欄で残し、次のエージェントが見つけられるようにする。欠けた欄は印と、何が欠けているかを書く。記録すると欄が順に現れる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 600,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
