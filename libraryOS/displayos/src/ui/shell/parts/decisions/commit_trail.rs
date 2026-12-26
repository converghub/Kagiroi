//! commit-trail（コミットの足跡）: the commits of a branch, newest on top,
//! each a dot on one rail with its short hash and title. The head carries
//! how its check stands: a ring while the check runs, then a mark. Picking
//! a commit moves a band to it on a spring and says what its check found.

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

/// One commit: its short hash, its title, and what its check found.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Commit<'a> {
    pub hash: &'a str,
    pub title: &'a str,
    pub check: &'a str,
}

/// The commits of `feature/parts-base` on 2026-12-08, newest
/// first, as its record says.
const COMMITS: [Commit<'static>; 6] = [
    Commit {
        hash: "99a5e08",
        title: "名前の印の頭文字を墨へ寄せる",
        check: "検査 5 段 ok",
    },
    Commit {
        hash: "a17edb2",
        title: "セルごとの描き直しが全体と同じことの試験",
        check: "検査 5 段 ok",
    },
    Commit {
        hash: "2319f03",
        title: "役に立ったかの印・探して選ぶ ほか 3 件",
        check: "検査 5 段 ok",
    },
    Commit {
        hash: "8cf28a7",
        title: "場所の道筋・札の入力 ほか 4 件",
        check: "組の試験のみ",
    },
    Commit {
        hash: "ad7f636",
        title: "一行の入力・選択の一覧 ほか 4 件",
        check: "組の試験のみ",
    },
    Commit {
        hash: "a055e31",
        title: "印のボタン・選ぶ印 ほか 3 件",
        check: "組の試験のみ",
    },
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 16)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 350),
        common::head_h(th) + row_h(th) * COMMITS.len() as i32 + scaled(th, 2),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("先頭を検査中", th.brand_low, None),
        ShellPartStateV1::Done => t("検査 5 段 ok", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("整形で落ちた", th.attention, Some(kit::Mark::Cross)),
        _ => t("6 コミット", th.ink_soft, None),
    }
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th)
}

/// The commit picked in the sample, if any.
fn picked(look: &PartLook) -> Option<usize> {
    (look.trying && look.value > 0).then(|| usize::from(look.value - 1).min(COMMITS.len() - 1))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look.state);
    let cy = common::head(
        surface,
        r,
        "feature/parts-base",
        None,
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    // The band under the commit picked.
    if look.trying && (look.value > 0 || look.spring.at_ms != 0) {
        let at = common::spring_at(look, 0.0, UNIT_PX);
        common::band(
            surface,
            ShellRect {
                x: r.x,
                y: top,
                w: r.w,
                h: rh * COMMITS.len() as i32,
            },
            at * rh as f32,
            rh as f32,
            true,
            th.brand,
            22,
        );
    }
    let rail_x = r.x + scaled(&th, 8);
    let (lc, la) = common::rest_line(&th);
    paint::line(
        surface,
        (rail_x as f32, (top + rh / 2) as f32),
        (
            rail_x as f32,
            (top + rh * COMMITS.len() as i32 - rh / 2) as f32,
        ),
        1.2,
        lc,
        la,
    );
    let head_stand = match look.state {
        ShellPartStateV1::Running => Stand::At,
        ShellPartStateV1::Done => Stand::Ok,
        ShellPartStateV1::Failed => Stand::Wrong,
        _ => Stand::Ahead,
    };
    let pick = picked(look);
    for (at, c) in COMMITS.iter().enumerate() {
        let row = ShellRect {
            x: r.x,
            y: top + at as i32 * rh,
            w: r.w,
            h: rh,
        };
        let rcy = row.y + rh / 2;
        if look.trying {
            let (lit, held) = common::touch(look, at as u8);
            common::row_wash(surface, row, lit, held);
        } else if look.state == ShellPartStateV1::Hover && at == 2 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        if at == 0 && head_stand != Stand::Ahead {
            paint::fill_circle(
                surface,
                rail_x as f32,
                rcy as f32,
                scaled(&th, 7) as f32,
                look.ground,
                255,
            );
            common::stand_mark(
                surface,
                rail_x as f32,
                rcy as f32,
                scaled(&th, 10) as f32,
                head_stand,
                look,
                kit::mark_drawn(look),
            );
        } else {
            let color = if at == 0 { th.brand } else { th.ink_faint };
            paint::fill_circle(
                surface,
                rail_x as f32,
                rcy as f32,
                scaled(&th, 3) as f32,
                color,
                255,
            );
        }
        let x = rail_x + scaled(&th, 12);
        let hash_style = common::mono(&th, 11, if at == 0 { th.brand } else { th.ink_faint });
        let hw = paint::text(
            surface,
            x,
            th.text_top(rcy, 11),
            hash_style,
            c.hash,
            scaled(&th, 60),
        );
        let tx = x + hw + scaled(&th, 8);
        // The check of the commit picked stands at the right of its row.
        let check_w = if pick == Some(at) {
            let t = look.value_out(MOVE_MS);
            let style = th.text(11, kit::faded(look.ground, th.ok, t));
            let w = paint::measure(c.check, style);
            let _ = paint::text(
                surface,
                row.right() - scaled(&th, 4) - w,
                th.text_top(rcy, 11),
                style,
                c.check,
                w + 1,
            );
            w + scaled(&th, 12)
        } else {
            0
        };
        let ink = if at == 0 || pick == Some(at) {
            th.ink
        } else {
            th.ink_soft
        };
        let _ = common::text_fit(
            surface,
            tx,
            th.text_top(rcy, 12),
            th.text(12, ink),
            c.title,
            row.right() - scaled(&th, 4) - check_w - tx,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS) || common::spring_moving(look, UNIT_PX);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let top = rows_y(th, r);
    for at in 0..COMMITS.len() as i32 {
        out.push(ShellRect {
            x: r.x,
            y: top + at * row_h(th),
            w: r.w,
            h: row_h(th),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let value = u16::from(control) + 1;
    if tried.value == value {
        return None;
    }
    let from = if tried.value == 0 {
        f32::from(control)
    } else {
        f32::from(tried.value - 1)
    };
    let spring = common::spring_to(tried, from, f32::from(control), now_ms);
    Some(tried.valued(value, now_ms).with_spring(spring))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "commit-trail",
    group: ShellPartGroupV1::Decisions,
    name: "コミットの足跡",
    role: "枝のコミットを新しい順に一本の線の上に並べる。先頭は検査中に輪が回り、結果の印になる。選ぶと帯がばねで移り、そのコミットの検査の結果が出る",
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
    play_ms: MOVE_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

/// The pixels a unit of the sample's spring is drawn as: it rests by them.
const UNIT_PX: f32 = 16.0;
