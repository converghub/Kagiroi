//! conflict-radar（衝突の見込み）: the agents working side by side, one
//! row a lane, against the shared files they touch, one column a file: a
//! dot where a lane touches a file. A file touched by more than one lane is
//! outlined in the color of attention with how many touch it. While the
//! lanes are watched a ring turns; picking a lane lights what it touches.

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

const FILES: [&str; 4] = ["kit.rs", "gallery.rs", "PARTS.md", "kernel/"];
/// The lanes, what they touch of the files, and what they change.
const LANES: [(&str, [bool; 4], &str); 4] = [
    (
        "parts-runs",
        [false, false, true, false],
        "runs/ と PARTS.md の runs の節",
    ),
    (
        "parts-decisions",
        [false, false, true, false],
        "decisions/ と PARTS.md の decisions の節",
    ),
    (
        "parts-kit",
        [true, true, true, false],
        "kit.rs・gallery.rs・float.rs と PARTS.md の 2 行",
    ),
    (
        "カーネルの整理",
        [false, false, false, true],
        "kernel/・abi/・linux_compat。ほかの担当は触らない",
    ),
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        common::head_h(th)
            + scaled(th, 16)
            + row_h(th) * LANES.len() as i32
            + common::foot_h(th)
            + scaled(th, 2),
    )
}

fn columns(th: &ShellThemeV1, r: ShellRect) -> (i32, i32) {
    let x0 = r.x + scaled(th, 108);
    (x0, (r.right() - x0) / FILES.len() as i32)
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th) + scaled(th, 16)
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("見張っている", th.brand_low, None),
        ShellPartStateV1::Done => t("節が別なので可", th.ok, Some(kit::Mark::Check)),
        _ => t("重なり 1 か所", th.attention, None),
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look.state);
    let ring = if look.state == ShellPartStateV1::Running {
        scaled(&th, 16)
    } else {
        0
    };
    let cy = common::head(
        surface,
        r,
        "同じファイルに触れる担当",
        None,
        common::tag_w(&th, &now) + ring,
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    if ring > 0 {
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
    let (x0, col) = columns(&th, r);
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    let t = common::value_t(look);
    // The files over their columns; one touched by several lanes outlined.
    let hy = top - scaled(&th, 8);
    for (f, name) in FILES.iter().enumerate() {
        let n = LANES.iter().filter(|l| l.1[f]).count();
        let x = x0 + col * f as i32;
        let shared = n > 1;
        if shared {
            let area = ShellRect {
                x: x + scaled(&th, 2),
                y: hy - scaled(&th, 8),
                w: col - scaled(&th, 4),
                h: rh * LANES.len() as i32 + scaled(&th, 16),
            };
            let color = if look.state == ShellPartStateV1::Done {
                th.ok
            } else {
                th.attention
            };
            paint::stroke_round_rect(surface, area, scaled(&th, 5), color, 150);
        }
        let _ = common::text_mid(
            surface,
            x,
            th.text_top(hy, 11),
            th.text(11, if shared { th.ink } else { th.ink_faint }),
            name,
            col,
        );
    }
    for (k, (name, touches, _)) in LANES.iter().enumerate() {
        let y = top + k as i32 * rh;
        let rcy = y + rh / 2;
        let row = ShellRect {
            x: r.x,
            y,
            w: r.w,
            h: rh,
        };
        if look.trying {
            let (lit, held) = common::touch(look, k as u8);
            common::row_wash(surface, row, lit, held);
        } else if look.state == ShellPartStateV1::Hover && k == 2 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let dim = picked.is_some_and(|p| p != k);
        let strength = if dim { 1.0 - 0.55 * t } else { 1.0 };
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(rcy, 11),
            common::mono(&th, 11, kit::faded(look.ground, th.ink_soft, strength)),
            name,
            x0 - r.x - scaled(&th, 8),
        );
        for (f, touched) in touches.iter().enumerate() {
            let cx = (x0 + col * f as i32 + col / 2) as f32;
            if *touched {
                let lit = picked == Some(k);
                let radius = scaled(&th, if lit { 5 } else { 4 }) as f32;
                common::dot(surface, cx, rcy as f32, radius, look.live, strength);
            } else {
                common::dot(surface, cx, rcy as f32, 1.5, th.ink_faint, 0.5 * strength);
            }
        }
    }
    let say = |v: u16| -> &'static str {
        if v > 0 {
            LANES[usize::from(v - 1).min(LANES.len() - 1)].2
        } else {
            match look.state {
                ShellPartStateV1::Running => "4 つの担当の作業中の変更を見張っている",
                ShellPartStateV1::Done => "PARTS.md は 3 つが触るが、節が別々で重ならない",
                _ => "PARTS.md に 3 つの担当が触れる",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x + scaled(&th, 4),
        r.right(),
        common::was(look).map(say),
        say(value),
        th.text(11, th.ink_soft),
        t,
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
    let top = rows_y(th, r);
    for k in 0..LANES.len() as i32 {
        out.push(ShellRect {
            x: r.x,
            y: top + k * row_h(th),
            w: r.w,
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
    id: "conflict-radar",
    group: ShellPartGroupV1::Decisions,
    name: "衝突の見込み",
    role: "並行の担当を行、共有のファイルを列にして、触れる所に点を置く。いくつもの担当が触れるファイルは注意の色で囲む。見張っている間は輪が回り、担当を選ぶとその担当が触れる所が明るくなる",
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
