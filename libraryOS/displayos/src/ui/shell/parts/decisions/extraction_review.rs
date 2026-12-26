//! extraction-review（取り出しの確認）: values taken out of a record, one
//! row each with the words of the record they came from, for a person to
//! confirm: each row says whether it was checked, and how — a check when
//! it matches, a cross when it does not. Taken out, the rows come one after
//! another while a ring turns; pressing a row steps it from unchecked to
//! matches to does not match. The sample is a line of the swap
//! supervisor's record of 2026-12-08.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The values: name, value taken out, the record's words.
const VALUES: [(&str, &str, &str); 4] = [
    ("版", "3.0.0 → 2.0.0", "\"from\":\"3.0.0\",\"to\":\"2.0.0\""),
    (
        "理由",
        "20 秒応答なし",
        "\"reason\":\"no_health_within_20.0s\"",
    ),
    ("戻すまで", "20,272 ms", "\"boundary_to_rollback\":20272"),
    (
        "続けた結果",
        "入れ替え前のもの",
        "\"state\":\"pre_swap_checkpoint\"",
    ),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * VALUES.len() as i32 + common::foot_h(th) + scaled(th, 4),
    )
}

/// How row `at` was checked in `look`: 0 not yet, 1 matches, 2 does not.
fn checked(look: &PartLook, at: usize) -> u16 {
    if look.trying {
        return (look.value >> (at * 2)) & 0b11;
    }
    match look.state {
        ShellPartStateV1::Done => 1,
        ShellPartStateV1::Failed => {
            if at == 2 {
                2
            } else {
                1
            }
        }
        _ => 0,
    }
}

fn tag(th: &ShellThemeV1, look: &PartLook) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    if !look.trying && look.state == ShellPartStateV1::Running {
        return t("取り出している", th.brand_low, None);
    }
    let marks: [u16; 4] = core::array::from_fn(|at| checked(look, at));
    if marks.contains(&2) {
        t("違う値がある", th.attention, Some(kit::Mark::Cross))
    } else if marks.iter().all(|m| *m == 1) {
        t("4 件とも合う", th.ok, Some(kit::Mark::Check))
    } else {
        t("確かめてください", th.ink_soft, None)
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look);
    let running = !look.trying && look.state == ShellPartStateV1::Running;
    let ring = if running { scaled(&th, 16) } else { 0 };
    let cy = common::head(
        surface,
        r,
        "入れ替えの記録 15 行目から",
        None,
        common::tag_w(&th, &now) + ring,
    );
    let before = look.from.map(|from| {
        let mut l = *look;
        l.state = from;
        tag(&th, &l)
    });
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    if running {
        common::stand_mark(
            surface,
            (r.right() - common::tag_w(&th, &now) - ring / 2 - 2) as f32,
            cy as f32,
            scaled(&th, 11) as f32,
            Stand::At,
            look,
            1.0,
        );
    }
    let since = if running && look.clock_ms != 0 {
        look.since_ms
    } else {
        REST
    };
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let name_w = scaled(&th, 64);
    let value_w = scaled(&th, 108);
    let mark_w = scaled(&th, 18);
    for (at, (name, value, source)) in VALUES.iter().enumerate() {
        // While taking out, the first rows have come; the rest come in.
        if running && at >= 3 {
            continue;
        }
        let (dy, s) = common::coming(&th, look, since, at);
        let y = top + at as i32 * rh + dy;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x: r.x,
            y,
            w: r.w,
            h: rh,
        };
        if look.trying {
            let (lit, held) = common::touch(look, at as u8);
            common::row_wash(surface, row, lit, held);
        } else if look.state == ShellPartStateV1::Hover && at == 1 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let mark = checked(look, at);
        let stand = match mark {
            1 => Stand::Ok,
            2 => Stand::Wrong,
            _ => Stand::Ahead,
        };
        common::stand_mark(
            surface,
            (r.x + scaled(&th, 8)) as f32,
            rcy as f32,
            scaled(&th, 9) as f32,
            stand,
            look,
            if look.trying {
                // Only the row just pressed draws its mark again.
                let changed =
                    common::was(look).is_some_and(|w| ((w ^ look.value) >> (at * 2)) & 0b11 != 0);
                if changed {
                    look.value_out(MOVE_MS)
                } else {
                    1.0
                }
            } else {
                kit::mark_drawn(look)
            },
        );
        let x = r.x + mark_w;
        let _ = common::text_fit(
            surface,
            x,
            th.text_top(rcy, 11),
            th.text(11, kit::faded(look.ground, th.ink_faint, s)),
            name,
            name_w - scaled(&th, 4),
        );
        let ink = if mark == 2 { th.attention } else { th.ink };
        let _ = common::text_fit(
            surface,
            x + name_w,
            th.text_top(rcy, 12),
            th.text(12, kit::faded(look.ground, ink, s)),
            value,
            value_w - scaled(&th, 6),
        );
        let sx = x + name_w + value_w;
        let _ = common::text_fit(
            surface,
            sx,
            th.text_top(rcy, 11),
            common::mono(&th, 11, kit::faded(look.ground, th.ink_faint, s)),
            source,
            r.right() - sx,
        );
    }
    let says = if look.trying {
        "行を押すと 未確認 → 合う → 違う の順に替わる"
    } else {
        match look.state {
            ShellPartStateV1::Running => "記録の行から値を取り出している",
            ShellPartStateV1::Done => "4 件とも記録と合う。改善の記録に入れる",
            ShellPartStateV1::Failed => "戻すまでの時間が記録と違う。取り出し直す",
            _ => "取り出した値を、もとの記録の言葉と見比べる",
        }
    };
    common::foot(
        surface,
        r,
        r.x,
        r.right(),
        None,
        says,
        th.text(11, th.ink_soft),
        1.0,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS.max(kit::MARK_MS));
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
    let top = r.y + common::head_h(th);
    for at in 0..VALUES.len() as i32 {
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
    let shift = u16::from(control) * 2;
    let now = (tried.value >> shift) & 0b11;
    let next = (now + 1) % 3;
    let value = (tried.value & !(0b11 << shift)) | (next << shift);
    Some(tried.valued(value, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "extraction-review",
    group: ShellPartGroupV1::Decisions,
    name: "取り出しの確認",
    role: "記録から取り出した値を、もとの記録の言葉と並べて本人が確かめる。合う値はチェック、違う値はバツの印と注意の色。取り出す間は行が順に現れて輪が回る。行を押すと未確認・合う・違うが替わる",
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
