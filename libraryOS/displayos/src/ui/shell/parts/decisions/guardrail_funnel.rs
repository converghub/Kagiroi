//! guardrail-funnel（守りの関門）: changes narrowing through the gates
//! that guard them: how many came to each gate, as a bar as long as their
//! number around one middle, with how many the gate held back. When a
//! gate's record comes its bar narrows to what passed, one gate after the
//! other; the gate at work turns a ring. Picking a gate says what it held
//! back and why.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One gate: its name, how many it let through, and what it held back.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Gate<'a> {
    pub name: &'a str,
    pub passed: u32,
    pub why: &'a str,
}

/// The candidates of a night's improvement, gate by gate.
const CAME: u32 = 12;
const GATES: [Gate<'static>; 5] = [
    Gate {
        name: "境界の台帳",
        passed: 11,
        why: "1 件: kernel/ に触れる",
    },
    Gate {
        name: "試験",
        passed: 8,
        why: "3 件: displayos の試験が落ちた",
    },
    Gate {
        name: "権限",
        passed: 7,
        why: "1 件: 接続先が増える。本人の確認へ",
    },
    Gate {
        name: "複製した VM",
        passed: 5,
        why: "2 件: 基準より遅い",
    },
    Gate {
        name: "試用",
        passed: 4,
        why: "1 件: 20 秒応答せず前の版に戻した",
    },
];
/// The gate at work in the cell of `Running`.
const AT: usize = 3;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 16)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 360),
        common::head_h(th)
            + row_h(th) * (GATES.len() as i32 + 1)
            + common::foot_h(th)
            + scaled(th, 2),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("比べている", th.brand_low, None),
        ShellPartStateV1::Done => t("4 件を入れた", th.ok, Some(kit::Mark::Check)),
        _ => t("候補 12 件", th.ink_soft, None),
    }
}

/// How many gates have their record in `state`.
fn recorded(state: ShellPartStateV1, trying: bool) -> usize {
    if trying {
        return GATES.len();
    }
    match state {
        ShellPartStateV1::Running => AT,
        ShellPartStateV1::Done => GATES.len(),
        _ => 0,
    }
}

fn rows_y(th: &ShellThemeV1, r: ShellRect) -> i32 {
    r.y + common::head_h(th)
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
        "守りの関門",
        Some("今夜の改善"),
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let rh = row_h(&th);
    let top = rows_y(&th, r);
    let label_w = scaled(&th, 92);
    let count_w = scaled(&th, 54);
    let area_x = r.x + label_w;
    let area_w = r.w - label_w - count_w;
    let mid = area_x + area_w / 2;
    let n = recorded(look.state, look.trying);
    // Gates whose record just came narrow one after another.
    let had = match look.from {
        Some(ShellPartStateV1::Running) if look.state == ShellPartStateV1::Done => AT,
        _ => 0,
    };
    let picked = (look.trying && look.value > 0).then(|| usize::from(look.value - 1));
    let digits = common::mono(&th, 11, th.ink);
    for row in 0..=GATES.len() {
        let y = top + row as i32 * rh;
        let rcy = y + rh / 2;
        let (name, count, before) = if row == 0 {
            ("候補", CAME, CAME)
        } else {
            let g = &GATES[row - 1];
            let before = if row == 1 {
                CAME
            } else {
                GATES[row - 2].passed
            };
            (g.name, g.passed, before)
        };
        let gate = row.checked_sub(1);
        let has_record = gate.is_none_or(|g| g < n);
        if let Some(g) = gate {
            if look.trying {
                let (lit, held) = common::touch(look, g as u8);
                let on = picked == Some(g);
                common::row_wash(
                    surface,
                    ShellRect {
                        x: r.x,
                        y,
                        w: r.w,
                        h: rh,
                    },
                    lit.max(if on { 0.8 } else { 0.0 }),
                    held,
                );
            } else if look.state == ShellPartStateV1::Hover && g == 1 {
                common::row_wash(
                    surface,
                    ShellRect {
                        x: r.x,
                        y,
                        w: r.w,
                        h: rh,
                    },
                    look.out(0, TOUCH_MS),
                    false,
                );
            }
        }
        let ink = if has_record {
            th.ink_soft
        } else {
            th.ink_faint
        };
        let _ = common::text_fit(
            surface,
            r.x + scaled(&th, 4),
            th.text_top(rcy, 11),
            th.text(11, ink),
            name,
            label_w - scaled(&th, 8),
        );
        // The bar: as wide as what came, narrowing to what passed when the
        // record comes.
        let t = match gate {
            Some(g) if has_record && g >= had && !look.trying => {
                look.out(STAGGER_MS * 2 * (g - had) as u64, SHOW_MS)
            }
            _ => 1.0,
        };
        // A gate without its record yet stands as wide as the last count
        // recorded.
        let last = if n == 0 { CAME } else { GATES[n - 1].passed };
        let shown = if has_record {
            before as f32 + (count as f32 - before as f32) * t
        } else {
            last as f32
        };
        let w = libm::roundf(area_w as f32 * shown / CAME as f32) as i32;
        let bar = ShellRect {
            x: mid - w / 2,
            y: rcy - scaled(&th, 4),
            w,
            h: scaled(&th, 8),
        };
        let color = if row == GATES.len() && has_record {
            th.ok
        } else {
            look.live
        };
        if has_record {
            paint::fill_round_rect(surface, bar, scaled(&th, 3), color, 190);
        } else {
            paint::stroke_round_rect(surface, bar, scaled(&th, 3), th.line, th.line_alpha.max(50));
        }
        // The number, and how many it held back.
        let cx = r.right() - count_w + scaled(&th, 8);
        if has_record {
            let num = super::super::super::format::text(format_args!("{count}"));
            let w = paint::text(
                surface,
                cx,
                th.text_top(rcy, 11),
                digits,
                num.as_str(),
                scaled(&th, 20),
            );
            if count < before {
                let held = super::super::super::format::text(format_args!("−{}", before - count));
                let _ = paint::text(
                    surface,
                    cx + w + scaled(&th, 5),
                    th.text_top(rcy, 11),
                    common::mono(&th, 11, th.attention),
                    held.as_str(),
                    scaled(&th, 24),
                );
            }
        } else if gate == Some(n) && look.state == ShellPartStateV1::Running {
            common::stand_mark(
                surface,
                (cx + scaled(&th, 6)) as f32,
                rcy as f32,
                scaled(&th, 10) as f32,
                Stand::At,
                look,
                1.0,
            );
        }
    }
    let says = |v: u16| -> &'static str {
        if v > 0 {
            GATES[usize::from(v - 1).min(GATES.len() - 1)].why
        } else {
            match look.state {
                ShellPartStateV1::Running => "3 つの関門を通った。複製した VM で比べている",
                ShellPartStateV1::Done => "12 件のうち 4 件が全部の関門を通った",
                _ => "関門を通るたびに候補が絞られる",
            }
        }
    };
    let value = if look.trying { look.value } else { 0 };
    common::foot(
        surface,
        r,
        r.x + scaled(&th, 4),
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
        ShellPartStateV1::Done => {
            look.within(STAGGER_MS * 2 * GATES.len() as u64 + SHOW_MS + kit::MARK_MS)
        }
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let top = rows_y(th, r) + row_h(th);
    for at in 0..GATES.len() as i32 {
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
    Some(tried.valued(if tried.value == value { 0 } else { value }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "guardrail-funnel",
    group: ShellPartGroupV1::Decisions,
    name: "守りの関門",
    role: "変更が境界の台帳・試験・権限・複製した VM・試用の関門で絞られていく様子を、数の長さの棒で示す。記録が来た関門から順に棒が細り、止めた数が出る。選ぶと止めた理由が出る",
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
    play_ms: STAGGER_MS * 2 * 5 + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
