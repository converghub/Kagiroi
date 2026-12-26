//! threat-model（脅威の見立て）: what a package asks for across the
//! guest's boundary, and what guards each: one row a thing asked for, a
//! line from the package across the boundary to it, and at the boundary a
//! mark of whether it is guarded — a check, or the mark of a gap with what
//! is missing. While a row is checked its ring turns; picking a row says
//! how it is guarded.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// What the package asks for, whether it is guarded, and how.
const ASKS: [(&str, bool, &str); 4] = [
    (
        "接続先 4 か所",
        false,
        "slot は表のプログラムにだけ渡す。ホストごとの絞り込みはまだ無い",
    ),
    (
        "/home/claude と /tmp",
        true,
        "ワークスペースの範囲の外には書けない",
    ),
    ("特別な権限", true, "setuid などは宣言していない"),
    ("取得元", true, "公式の配布元。チェックサムを照合した"),
];
/// The row checked in the cell of `Running`.
const AT: usize = 2;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * ASKS.len() as i32 + common::foot_h(th) + scaled(th, 4),
    )
}

fn package_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let top = r.y + common::head_h(th);
    let h = scaled(th, 22);
    ShellRect {
        x: r.x,
        y: top + (row_h(th) * ASKS.len() as i32 - h) / 2,
        w: scaled(th, 104),
        h,
    }
}

fn boundary_x(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.x + scaled(th, 150)
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("確かめている", th.brand_low, None),
        ShellPartStateV1::Done => t("守れていない点 1", th.attention, None),
        _ => t("見立て前", th.ink_soft, None),
    }
}

fn stand(state: ShellPartStateV1, trying: bool, at: usize) -> Stand {
    let checked = trying || state == ShellPartStateV1::Done;
    if checked || (state == ShellPartStateV1::Running && at < AT) {
        if ASKS[at].1 { Stand::Ok } else { Stand::Waits }
    } else if state == ShellPartStateV1::Running && at == AT {
        Stand::At
    } else {
        Stand::Ahead
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(
        &th,
        if look.trying {
            ShellPartStateV1::Done
        } else {
            look.state
        },
    );
    let cy = common::head(
        surface,
        r,
        "claude-code 2.1.332 が求めるもの",
        None,
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let pkg = package_rect(&th, r);
    common::node(
        surface,
        pkg,
        "claude-code",
        th.ink,
        common::rest_line(&th),
        0,
    );
    let bx = boundary_x(&th, r);
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    // The boundary: a dashed line with its name.
    let (lc, la) = common::rest_line(&th);
    let mut y = top;
    while y < top + rh * ASKS.len() as i32 {
        paint::line(
            surface,
            (bx as f32, y as f32),
            (bx as f32, (y + scaled(&th, 4)) as f32),
            1.2,
            lc,
            la.saturating_mul(2),
        );
        y += scaled(&th, 7);
    }
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    for (at, (asked, _, _)) in ASKS.iter().enumerate() {
        let y = top + at as i32 * rh;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x: bx - scaled(&th, 10),
            y,
            w: r.right() - bx + scaled(&th, 10),
            h: rh,
        };
        if look.trying {
            let (lit, held) = common::touch(look, at as u8);
            common::row_wash(
                surface,
                row,
                lit.max(if picked == Some(at) { 0.8 } else { 0.0 }),
                held,
            );
        } else if look.state == ShellPartStateV1::Hover && at == 0 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let s = stand(look.state, look.trying, at);
        // The line from the package across the boundary.
        let from = common::side(pkg, true);
        let to = ((bx + scaled(&th, 16)) as f32, rcy as f32);
        let color = if s == Stand::Waits { th.attention } else { lc };
        common::elbow(
            surface,
            from,
            to,
            1.0,
            1.2,
            color,
            if s == Stand::Waits {
                200
            } else {
                la.saturating_mul(2)
            },
        );
        paint::fill_circle(
            surface,
            bx as f32,
            rcy as f32,
            scaled(&th, 6) as f32,
            look.ground,
            255,
        );
        common::stand_mark(
            surface,
            bx as f32,
            rcy as f32,
            scaled(&th, 10) as f32,
            s,
            look,
            if look.trying {
                1.0
            } else {
                kit::mark_drawn(look)
            },
        );
        let _ = common::text_fit(
            surface,
            bx + scaled(&th, 20),
            th.text_top(rcy, 12),
            th.text(
                12,
                if s == Stand::Waits {
                    th.attention
                } else {
                    th.ink
                },
            ),
            asked,
            r.right() - bx - scaled(&th, 20),
        );
    }
    let says = |v: u16| -> &'static str {
        if v > 0 {
            ASKS[usize::from(v - 1).min(ASKS.len() - 1)].2
        } else {
            match look.state {
                ShellPartStateV1::Running => "特別な権限の宣言を、説明書きと照らしている",
                ShellPartStateV1::Done => "接続先は表で絞っているが、ホストごとには絞れていない",
                _ => "パッケージが境界の外に求めるものを並べる",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        common::was(look).map(says),
        says(value),
        th.text(11, th.ink_soft),
        common::value_t(look),
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let bx = boundary_x(th, r);
    let top = r.y + common::head_h(th);
    for at in 0..ASKS.len() as i32 {
        out.push(ShellRect {
            x: bx - scaled(th, 10),
            y: top + at * row_h(th),
            w: r.right() - bx + scaled(th, 10),
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "threat-model",
    group: ShellPartGroupV1::Decisions,
    name: "脅威の見立て",
    role: "パッケージがゲストの境界の外に求めるもの（接続先・ファイルの範囲・特別な権限・取得元）を線で結び、境界の上に守れているか（チェック）、守れていない点か（待ちの印）を置く。確かめている行は輪が回り、選ぶと守り方が出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
