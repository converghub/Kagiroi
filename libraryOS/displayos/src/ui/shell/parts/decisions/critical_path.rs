//! critical-path（決め手の道筋）: the steps of a piece of work along a
//! time axis, each a bar from when it started to when it ended, and the
//! chain of them that decides how long the whole takes drawn strong and
//! joined, the others faint. Measured, the bars grow in one after another
//! and the whole time is written at the end of the chain; the step still
//! being measured turns a ring. The sample is a guest's start up to the
//! first frame of Dawn.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STAGGER_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// One step: its name, when it started and ended (ms), and whether it is
/// on the chain that decides the whole.
const STEPS: [(&str, u32, u32, bool); 5] = [
    ("カーネル", 0, 420, true),
    ("StorageOS", 420, 1_310, true),
    ("NetworkOS", 420, 980, false),
    ("DisplayOS", 1_310, 2_880, true),
    ("最初の絵", 2_880, 3_560, true),
];
const WHOLE: u32 = 3_600;
/// The steps measured in the cell of `Running`.
const MEASURED: usize = 3;

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 15)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * STEPS.len() as i32 + scaled(th, 20) + common::foot_h(th),
    )
}

fn tag(th: &ShellThemeV1, state: ShellPartStateV1) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    match state {
        ShellPartStateV1::Running => t("計測中", th.brand_low, None),
        ShellPartStateV1::Done => t("3.56 秒", th.ok, Some(kit::Mark::Check)),
        _ => t("前回 3.56 秒", th.ink_soft, None),
    }
}

/// The axis: where 0 ms is and how many pixels a millisecond is.
fn axis(th: &ShellThemeV1, r: ShellRect) -> (i32, f32) {
    let x0 = r.x + scaled(th, 74);
    let w = r.right() - x0 - scaled(th, 8);
    (x0, w as f32 / WHOLE as f32)
}

fn toggle_rect(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> ShellRect {
    let words = if look.value == 1 {
        "全部を見る"
    } else {
        "決め手だけ"
    };
    common::button_at(th, r.right(), r.bottom() - common::button_h(th), words)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = if look.trying {
        ShellPartStateV1::Done
    } else {
        look.state
    };
    let now = tag(&th, state);
    let cy = common::head(
        surface,
        r,
        "ゲストの起動から最初の絵まで",
        None,
        common::tag_w(&th, &now),
    );
    let before = look.from.map(|from| tag(&th, from));
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let (x0, per) = axis(&th, r);
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let measured = match state {
        ShellPartStateV1::Running => MEASURED,
        ShellPartStateV1::Done => STEPS.len(),
        _ => STEPS.len(),
    };
    let fresh = matches!(state, ShellPartStateV1::Running | ShellPartStateV1::Done) && !look.trying;
    let only = if look.trying {
        let to = f32::from(look.value.min(1));
        let from = common::was(look).map_or(to, |w| f32::from(w.min(1)));
        from + (to - from) * look.value_out(MOVE_MS)
    } else {
        0.0
    };
    // The ticks of the axis.
    let ay = top + rh * STEPS.len() as i32 + scaled(&th, 2);
    let (lc, la) = common::rest_line(&th);
    for s in 0..=3 {
        let x = x0 + libm::roundf(s as f32 * 1000.0 * per) as i32;
        paint::line(
            surface,
            (x as f32 + 0.5, top as f32),
            (x as f32 + 0.5, ay as f32),
            1.0,
            lc,
            la / 2,
        );
        let label = super::super::super::format::text(format_args!("{s} 秒"));
        let _ = paint::text(
            surface,
            x + scaled(&th, 2),
            th.text_top(ay + scaled(&th, 6), 11),
            th.text(11, th.ink_faint),
            label.as_str(),
            scaled(&th, 40),
        );
    }
    let mut last_end: Option<(f32, f32)> = None;
    for (at, (name, start, end, critical)) in STEPS.iter().enumerate() {
        let y = top + at as i32 * rh;
        let rcy = y + rh / 2;
        let faint = if *critical { 0.0 } else { 0.6 * only };
        let _ = common::text_fit(
            surface,
            r.x,
            th.text_top(rcy, 11),
            th.text(
                11,
                kit::faded(
                    look.ground,
                    if *critical { th.ink } else { th.ink_soft },
                    1.0 - faint,
                ),
            ),
            name,
            x0 - r.x - scaled(&th, 6),
        );
        let bx = x0 as f32 + *start as f32 * per;
        let full = (*end - *start) as f32 * per;
        if at < measured {
            let t = if fresh && !(state == ShellPartStateV1::Done && at < MEASURED) {
                let first = if state == ShellPartStateV1::Done {
                    MEASURED
                } else {
                    0
                };
                look.out(STAGGER_MS * 2 * (at - first.min(at)) as u64, SHOW_MS)
            } else {
                1.0
            };
            let w = libm::roundf(full * t) as i32;
            let color = if *critical { look.live } else { th.ink_faint };
            let alpha = if *critical {
                220.0
            } else {
                150.0 * (1.0 - 0.7 * only)
            };
            if w > 0 {
                paint::fill_round_rect(
                    surface,
                    ShellRect {
                        x: libm::roundf(bx) as i32,
                        y: rcy - scaled(&th, 4),
                        w,
                        h: scaled(&th, 8),
                    },
                    scaled(&th, 2),
                    color,
                    alpha as u8,
                );
            }
            // The chain: a short line down from the end of one critical
            // step to the start of the next.
            if *critical && t >= 1.0 {
                if let Some((px, py)) = last_end {
                    paint::line(surface, (px, py), (px, rcy as f32), 1.2, look.live, 180);
                }
                last_end = Some((bx + full, rcy as f32));
            }
            let ms = super::super::super::format::text(format_args!(
                "{:.2}",
                (*end - *start) as f32 / 1000.0
            ));
            let label_x = libm::roundf(bx + full) as i32 + scaled(&th, 4);
            if t >= 1.0 && label_x + scaled(&th, 26) <= r.right() {
                let _ = paint::text(
                    surface,
                    label_x,
                    th.text_top(rcy, 11),
                    common::mono(&th, 11, kit::faded(look.ground, th.ink_faint, 1.0 - faint)),
                    ms.as_str(),
                    scaled(&th, 30),
                );
            }
        } else if at == measured && state == ShellPartStateV1::Running {
            common::stand_mark(
                surface,
                bx + scaled(&th, 6) as f32,
                rcy as f32,
                scaled(&th, 10) as f32,
                Stand::At,
                look,
                1.0,
            );
        } else {
            paint::stroke_round_rect(
                surface,
                ShellRect {
                    x: libm::roundf(bx) as i32,
                    y: rcy - scaled(&th, 4),
                    w: full as i32,
                    h: scaled(&th, 8),
                },
                scaled(&th, 2),
                th.line,
                th.line_alpha.max(40),
            );
        }
    }
    if look.trying {
        let b = toggle_rect(&th, r, look);
        let words = if look.value == 1 {
            "全部を見る"
        } else {
            "決め手だけ"
        };
        common::button(surface, b, look, 0, words, ButtonLevel::Normal);
    }
    let says = match state {
        ShellPartStateV1::Running => "DisplayOS を計測している",
        ShellPartStateV1::Done => "決め手は カーネル → StorageOS → DisplayOS → 最初の絵",
        _ => "前回の計測。灰色の棒は決め手でない段",
    };
    let right = if look.trying {
        toggle_rect(&th, r, look).x - scaled(&th, 8)
    } else {
        r.right()
    };
    common::foot(
        surface,
        r,
        r.x,
        right,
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
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(STAGGER_MS * 2 * 2 + SHOW_MS + kit::MARK_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(toggle_rect(th, r, look));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued(1 - tried.value.min(1), now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "critical-path",
    group: ShellPartGroupV1::Decisions,
    name: "決め手の道筋",
    role: "作業の段を時間の軸の棒で並べ、全体の時間を決めている段の連なりを濃くつないで示す。計測が来た段から棒が伸び、計測中の段は輪が回る。決め手だけを残して見られる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: STAGGER_MS * 4 + SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};
