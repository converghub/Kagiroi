//! flow-builder（流れを組む）: the steps of a self-improvement put in
//! order as nodes joined by arrows, rearranged with the keys: pick a step,
//! then move it earlier or later. The steps slide to their new places. A
//! move that would break the guards — testing before making, putting in
//! before testing or comparing — is refused: the step stays, a cross marks
//! it and the line under the flow says which rule it would break.
//!
//! Read for Kagiroi: the flow is not built by dragging on a canvas; it is
//! put in order with the keys.
// PARTS.md: 読み替え: 絵で組んで実行する画面ではなく、自己改善の流れの順をキーで並べ替え、守りの決まりに反する順を断る

use super::super::super::layout::ShellRect;
use super::super::super::motion::{SHOW_MS, TOUCH_MS};
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel};
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const STEPS: [&str; 6] = ["見つける", "案", "作る", "検査", "比べる", "入れる"];
/// The rules: (a, b, words) — step `a` comes before step `b`.
const RULES: [(usize, usize, &str); 5] = [
    (0, 1, "案は見つけた後"),
    (1, 2, "作るのは案の後"),
    (2, 3, "検査は作った後"),
    (2, 4, "比べるのは作った後"),
    (3, 5, "入れるのは検査の後"),
];
const RULE_COMPARE: &str = "入れるのは比べた後";
const N: usize = 6;

// ---- the order, kept in the sample's value ---------------------------------------
//
// value = order (as its place among the 720 orders) × 16 + refused × 8 +
// the step picked (0 to 5; 6: none).

fn order_of(index: u16) -> [usize; N] {
    let mut left: [usize; N] = core::array::from_fn(|i| i);
    let mut count = N;
    let mut out = [0; N];
    let mut rest = usize::from(index);
    let mut f = 120; // 5!
    for (k, slot) in out.iter_mut().enumerate() {
        let at = rest / f;
        rest %= f;
        *slot = left[at];
        for j in at..count - 1 {
            left[j] = left[j + 1];
        }
        count -= 1;
        if k < N - 1 {
            f /= N - 1 - k;
        }
    }
    out
}

fn index_of(order: &[usize; N]) -> u16 {
    let mut index = 0;
    let mut f = 120;
    for k in 0..N {
        let smaller = order[k + 1..].iter().filter(|o| **o < order[k]).count();
        index += smaller * f;
        if k < N - 1 {
            f /= N - 1 - k;
        }
    }
    index as u16
}

fn unpack(value: u16) -> ([usize; N], bool, Option<usize>) {
    let picked = usize::from(value % 8);
    (
        order_of((value / 16).min(719)),
        value / 8 % 2 == 1,
        (picked < N).then_some(picked),
    )
}

fn pack(order: &[usize; N], refused: bool, picked: Option<usize>) -> u16 {
    index_of(order) * 16 + if refused { 8 } else { 0 } + picked.map_or(6, |p| p as u16)
}

/// The rule a step order breaks, if any.
fn broken(order: &[usize; N]) -> Option<&'static str> {
    let place = |step: usize| order.iter().position(|s| *s == step).unwrap_or(0);
    for (a, b, words) in RULES {
        if place(a) > place(b) {
            return Some(words);
        }
    }
    (place(4) > place(5)).then_some(RULE_COMPARE)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 104))
}

fn node_rect(th: &ShellThemeV1, r: ShellRect, place: f32) -> ShellRect {
    let w = scaled(th, 54);
    let gap = (r.w - w * N as i32) as f32 / (N - 1) as f32;
    ShellRect {
        x: r.x + libm::roundf(place * (w as f32 + gap)) as i32,
        y: r.y + common::head_h(th) + scaled(th, 4),
        w,
        h: scaled(th, 22),
    }
}

fn move_rects(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 2] {
    let h = common::button_h(th);
    let w1 = widgets::button_width(th, "前へ");
    let w2 = widgets::button_width(th, "後へ");
    let y = r.bottom() - h;
    [
        ShellRect {
            x: r.right() - w2 - scaled(th, 6) - w1,
            y,
            w: w1,
            h,
        },
        ShellRect {
            x: r.right() - w2,
            y,
            w: w2,
            h,
        },
    ]
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Option<Tag<'static>> {
    let t = |words, color, mark| Some(Tag { words, color, mark });
    match state {
        ShellPartStateV1::Failed => t("守りに反する", th.attention, Some(kit::Mark::Cross)),
        ShellPartStateV1::Disabled => t("本人だけが変える", th.ink_faint, None),
        _ => None,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let off = look.state == ShellPartStateV1::Disabled;
    let (order, refused, picked) = if look.trying {
        unpack(look.value)
    } else if look.state == ShellPartStateV1::Failed {
        // Asked to put testing before making: refused.
        (core::array::from_fn(|i| i), true, Some(3))
    } else {
        (core::array::from_fn(|i| i), false, None)
    };
    let before = common::was(look).map(|w| unpack(w).0);
    let t = look.value_out(SHOW_MS);
    let now = tag(
        &th,
        if refused {
            ShellPartStateV1::Failed
        } else {
            look.state
        },
    );
    let tw = now.as_ref().map_or(0, |n| common::tag_w(&th, n));
    let cy = common::head(
        surface,
        r,
        "自己改善の流れ",
        Some("節を選び、前へ・後へで並べ替える"),
        tw,
    );
    if let Some(now) = now {
        let was_tag = look.from.and_then(|from| tag(&th, from));
        common::head_tag(surface, r, cy, look, &now, was_tag.as_ref());
    }
    let place_of =
        |order: &[usize; N], step: usize| order.iter().position(|s| *s == step).unwrap_or(0) as f32;
    // The arrows between the places, then the steps over them.
    let (lc, la) = common::rest_line(&th);
    for k in 0..N - 1 {
        let a = common::side(node_rect(&th, r, k as f32), true);
        let b = common::side(node_rect(&th, r, k as f32 + 1.0), false);
        super::super::super::paint::line(
            surface,
            (a.0 + 1.0, a.1),
            (b.0 - 1.0, b.1),
            1.2,
            lc,
            la.saturating_mul(2),
        );
        common::arrow_head(
            surface,
            (b.0 - 1.0, b.1),
            (1.0, 0.0),
            scaled(&th, 4) as f32,
            lc,
            la.saturating_mul(3),
        );
    }
    for (step, name) in STEPS.iter().enumerate() {
        let to = place_of(&order, step);
        let from = before.map_or(to, |b| place_of(&b, step));
        let place = from + (to - from) * t;
        let rect = node_rect(&th, r, place);
        let is_picked = picked == Some(step);
        let edge = if is_picked && refused {
            (th.attention, 220)
        } else if is_picked {
            (look.live, 220)
        } else {
            common::rest_line(&th)
        };
        let (lit, held) = if look.trying {
            common::touch(look, step as u8)
        } else if look.state == ShellPartStateV1::Hover && step == 3 {
            (look.out(0, TOUCH_MS), false)
        } else {
            (0.0, false)
        };
        let wash = if held { 28 } else { (16.0 * lit) as u8 };
        let ink = if off { th.ink_soft } else { th.ink };
        common::node(surface, rect, name, ink, edge, wash);
        if is_picked && refused {
            let size = scaled(&th, 9) as f32;
            super::super::super::paint::fill_circle(
                surface,
                rect.right() as f32,
                rect.y as f32,
                size * 0.7,
                look.ground,
                255,
            );
            common::stand_mark(
                surface,
                rect.right() as f32,
                rect.y as f32,
                size,
                Stand::Wrong,
                look,
                if look.trying {
                    look.value_out(SHOW_MS)
                } else {
                    kit::mark_drawn(look)
                },
            );
        }
    }
    // The line under the flow: the rule a refused move would break, or
    // what to do.
    let says: &str = if refused {
        match (look.trying, picked) {
            (true, Some(p)) => {
                // The move that was refused: the picked step one place
                // earlier or later; say the rule it breaks.
                let at = order.iter().position(|s| *s == p).unwrap_or(0);
                let mut earlier = order;
                if at > 0 {
                    earlier.swap(at, at - 1);
                }
                let mut later = order;
                if at + 1 < N {
                    later.swap(at, at + 1);
                }
                broken(&earlier)
                    .or(broken(&later))
                    .unwrap_or("守りに反する")
            }
            _ => "検査は作った後",
        }
    } else if off {
        "流れの順は本人だけが変えられる"
    } else {
        match picked {
            Some(p) => STEPS[p],
            None => "検査と比べるは入れ替えられる。ほかは守りの順",
        }
    };
    let right = if look.trying {
        move_rects(&th, r)[0].x - scaled(&th, 8)
    } else {
        r.right()
    };
    let style = th.text(11, if refused { th.attention } else { th.ink_soft });
    let prefix_style = th.text(11, th.ink_faint);
    let lead = if refused {
        "断った: "
    } else if picked.is_some() {
        "選んだ節: "
    } else {
        ""
    };
    let ly = r.bottom() - scaled(&th, 9);
    let lw = common::text_fit(
        surface,
        r.x,
        th.text_top(ly, 11),
        prefix_style,
        lead,
        right - r.x,
    );
    let _ = common::text_fit(
        surface,
        r.x + lw,
        th.text_top(ly, 11),
        style,
        says,
        right - r.x - lw,
    );
    if look.trying {
        let [b1, b2] = move_rects(&th, r);
        let can = picked.is_some();
        if can {
            common::button(surface, b1, look, N as u8, "前へ", ButtonLevel::Normal);
            common::button(surface, b2, look, N as u8 + 1, "後へ", ButtonLevel::Normal);
        } else {
            common::button_off(surface, b1, "前へ");
            common::button_off(surface, b2, "後へ");
        }
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Failed => look.within(kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let (order, _, picked) = unpack(look.value);
    // The steps in the order they stand, so that Tab goes left to right.
    for step in 0..N {
        let place = order.iter().position(|s| *s == step).unwrap_or(0);
        out.push(node_rect(th, r, place as f32));
    }
    if picked.is_some() {
        for b in move_rects(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let (order, _, picked) = unpack(if tried.changed_ms == 0 && tried.value == 0 {
        pack(&core::array::from_fn(|i| i), false, None)
    } else {
        tried.value
    });
    let control = usize::from(control);
    if control < N {
        let picked = if picked == Some(control) {
            None
        } else {
            Some(control)
        };
        return Some(tried.valued(pack(&order, false, picked), now_ms));
    }
    let step = picked?;
    let at = order.iter().position(|s| *s == step)?;
    let to = if control == N {
        at.checked_sub(1)?
    } else if at + 1 < N {
        at + 1
    } else {
        return None;
    };
    let mut moved = order;
    moved.swap(at, to);
    if broken(&moved).is_some() {
        return Some(tried.valued(pack(&order, true, Some(step)), now_ms));
    }
    Some(tried.valued(pack(&moved, false, Some(step)), now_ms))
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    // A sample that was never pressed has nothing picked.
    if tried.changed_ms == 0 && tried.value == 0 {
        look.value = pack(&core::array::from_fn(|i| i), false, None);
    }
    look
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "flow-builder",
    group: ShellPartGroupV1::Decisions,
    name: "流れを組む",
    role: "自己改善の流れ（見つける・案・作る・検査・比べる・入れる）を節と矢印で並べ、キーで節を選んで前へ・後へ並べ替える。節は新しい場所へ滑る。守りに反する並べ替えは断り、どの決まりに反するかを書く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
};
