//! blur-crossfade, read as 入れ替え: one word makes way for another. The
//! CPU does not draw blur, so the change is said with place and strength
//! alone: the old word goes up and fades, the new one comes up from below
//! into its place, and the box takes the new width on the way.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::swap;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

/// The sample's words: what it said, and what it says after the change.
const BEFORE: &str = "システムコールの回数を読んでいます";
const AFTER: &str = "原因をまとめています";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let style = th.text(13, th.ink);
    (
        paint::measure(BEFORE, style).max(paint::measure(AFTER, style)) + scaled(th, 26),
        scaled(th, 30),
    )
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let style = th.text(13, th.ink_soft);
    let t = if look.state == ShellPartStateV1::Running {
        look.out(0, MOVE_MS)
    } else {
        0.0
    };
    let (old, new) = if look.state == ShellPartStateV1::Running {
        (Some((BEFORE, style)), (AFTER, style))
    } else {
        (None, (BEFORE, style))
    };
    // The box follows the words' width.
    let w = if look.state == ShellPartStateV1::Running {
        swap::width(
            paint::measure(BEFORE, style),
            paint::measure(AFTER, style),
            t,
        )
    } else {
        paint::measure(BEFORE, style)
    } + scaled(&th, 24);
    let h = scaled(&th, 26);
    let frame = ShellRect {
        x: r.x,
        y: r.y + (r.h - h) / 2,
        w: w.min(r.w),
        h,
    };
    paint::stroke_round_rect(surface, frame, h / 2, th.line, th.line_alpha.max(40));
    let inner = kit::grown(frame, -2);
    kit::text_swap(
        surface,
        inner,
        frame.x + scaled(&th, 12),
        th.text_top(frame.y + h / 2, 13),
        old,
        new,
        t,
        SWAP_PX * th.font_scale as f32 / 100.0,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    look.state == ShellPartStateV1::Running && look.within(MOVE_MS)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "blur-crossfade",
    group: ShellPartGroupV1::Effects,
    name: "入れ替え",
    role: "言葉が上へ抜けて、次の言葉が下から入る形で入れ替える。枠は新しい言葉の幅になる",
    status: ShellPartStatusV1::Done,
    states: &[ShellPartStateV1::Idle, ShellPartStateV1::Running],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + 200,
    ..PartV1::BASE
};
