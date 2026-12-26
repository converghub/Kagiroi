//! integration-picker（つなぐ先を選ぶ）: what an agent can be joined to —
//! the host's door through mcpfs, Kagiroi's own tools, the places packages
//! come from — one row each with what it is, what it may do and a switch.
//! Switching one on or off moves its knob; joining turns a ring on the row,
//! and a door that cannot be joined says why.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// The places to join: kind, name, what it may do, on at first.
const DOORS: [(&str, &str, &str, bool); 5] = [
    (
        "MCP",
        "kagiroi-host（mcpfs）",
        "ビルド・検査・比較を頼む",
        true,
    ),
    ("道具", "KLog2 を読む", "読むだけ", true),
    ("道具", "パッケージ（pkgd）", "足すときは本人が確認", false),
    ("出どころ", "Debian bookworm", "許可した 7 つだけ", true),
    (
        "出どころ",
        "Anthropic の配布元",
        "Claude Code の取得",
        false,
    ),
];
/// The door joined in the cell of `Running`, and the one that cannot be.
const JOINING: usize = 2;
const REFUSED: usize = 4;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * DOORS.len() as i32 + common::foot_h(th) + scaled(th, 4),
    )
}

/// Which doors are on in `look`.
fn on(look: &PartLook) -> [bool; 5] {
    if look.trying {
        return core::array::from_fn(|at| DOORS[at].3 ^ (look.value >> at & 1 == 1));
    }
    let mut out = DOORS.map(|d| d.3);
    if look.state == ShellPartStateV1::Done {
        out[JOINING] = true;
    }
    out
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1, count: usize) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("つないでいる", th.brand_low, None),
        ShellPartStateV1::Done => t("pkgd をつないだ", th.ok, Some(kit::Mark::Check)),
        ShellPartStateV1::Failed => t("つなげない", th.attention, Some(kit::Mark::Cross)),
        _ => t(
            match count {
                3 => "3 つをつないでいる",
                4 => "4 つをつないでいる",
                5 => "5 つをつないでいる",
                2 => "2 つをつないでいる",
                1 => "1 つをつないでいる",
                _ => "つないでいない",
            },
            th.ink_soft,
            None,
        ),
    }
}

fn switch_rect(th: &ShellThemeV1, row: ShellRect) -> ShellRect {
    let w = scaled(th, 24);
    let h = scaled(th, 12);
    ShellRect {
        x: row.right() - w - scaled(th, 2),
        y: row.y + (row.h - h) / 2,
        w,
        h,
    }
}

/// A small switch: its knob `t` (0.0 off to 1.0 on) of the way across.
fn draw_switch(surface: &mut Surface<'_>, r: ShellRect, t: f32, live: Rgb, strength: f32) {
    let th = surface.th;
    let ground = paint::mix(th.line, live, t);
    let alpha = (f32::from(th.line_alpha.max(40)) + (200.0 - f32::from(th.line_alpha.max(40))) * t)
        * strength;
    paint::fill_round_rect(surface, r, r.h / 2, ground, alpha as u8);
    let knob = r.h as f32 / 2.0 - 2.0;
    let x = r.x as f32 + 2.0 + knob + (r.w as f32 - 4.0 - knob * 2.0) * t;
    paint::fill_circle(
        surface,
        x,
        r.y as f32 + r.h as f32 / 2.0,
        knob,
        th.card,
        (255.0 * strength) as u8,
    );
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now_on = on(look);
    let count = now_on.iter().filter(|o| **o).count();
    let now = tag(
        &th,
        if look.trying {
            ShellPartStateV1::Idle
        } else {
            look.state
        },
        count,
    );
    let cy = common::head(
        surface,
        r,
        "ゲストの Claude につなぐ先",
        None,
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from, count));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let kind_w = scaled(&th, 52);
    let name_w = scaled(&th, 140);
    let was_on: Option<[bool; 5]> =
        common::was(look).map(|w| core::array::from_fn(|at| DOORS[at].3 ^ (w >> at & 1 == 1)));
    for (at, (kind, name, may, _)) in DOORS.iter().enumerate() {
        let y = top + at as i32 * rh;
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
        } else if look.state == ShellPartStateV1::Hover && at == 0 {
            common::row_wash(surface, row, look.out(0, TOUCH_MS), false);
        }
        let refused = !look.trying && look.state == ShellPartStateV1::Failed && at == REFUSED;
        let joining = !look.trying && look.state == ShellPartStateV1::Running && at == JOINING;
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(rcy, 11),
            th.text(11, th.ink_faint),
            kind,
            kind_w - scaled(&th, 6),
        );
        let _ = common::text_fit(
            surface,
            r.x + kind_w,
            th.text_top(rcy, 12),
            th.text(12, if now_on[at] { th.ink } else { th.ink_soft }),
            name,
            name_w - scaled(&th, 6),
        );
        let sw = switch_rect(&th, row);
        let note_x = r.x + kind_w + name_w;
        let mark_room = if joining || refused {
            scaled(&th, 16)
        } else {
            0
        };
        let _ = common::text_fit(
            surface,
            note_x,
            th.text_top(rcy, 11),
            th.text(11, if refused { th.attention } else { th.ink_faint }),
            if refused {
                "許可していない接続先"
            } else {
                may
            },
            sw.x - note_x - scaled(&th, 6) - mark_room,
        );
        if joining || refused {
            common::stand_mark(
                surface,
                (sw.x - scaled(&th, 10)) as f32,
                rcy as f32,
                scaled(&th, 10) as f32,
                if joining { Stand::At } else { Stand::Wrong },
                look,
                kit::mark_drawn(look),
            );
        }
        let target = if now_on[at] { 1.0 } else { 0.0 };
        let t = match was_on {
            Some(w) if w[at] != now_on[at] => {
                let from = if w[at] { 1.0 } else { 0.0 };
                from + (target - from) * look.value_out(MOVE_MS)
            }
            _ if look.state == ShellPartStateV1::Done && at == JOINING && !look.trying => {
                look.out(0, MOVE_MS)
            }
            _ => target,
        };
        draw_switch(surface, sw, t, look.live, if refused { 0.5 } else { 1.0 });
    }
    let says = match (look.trying, look.state) {
        (false, ShellPartStateV1::Running) => {
            "pkgd につないでいる。足す操作は承認のカードで本人が答える"
        }
        (false, ShellPartStateV1::Done) => "pkgd をつないだ。読む操作だけ確認なしで使える",
        (false, ShellPartStateV1::Failed) => "Anthropic の配布元は、取得の許可がまだ無い",
        _ => "読むだけの道具は確認なし。変える操作は本人が答える",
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
        return look.value_within(MOVE_MS);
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
    for at in 0..DOORS.len() as i32 {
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
    Some(tried.valued(tried.value ^ (1 << control), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "integration-picker",
    group: ShellPartGroupV1::Decisions,
    name: "つなぐ先を選ぶ",
    role: "ゲストの Claude につなぐ先（mcpfs のホスト側の窓口、Kagiroi の道具、パッケージの出どころ）を、種類・できること・切り替えのつまみで一行ずつ並べる。つなぐ間は輪が回り、つなげない先は理由を出す",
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
