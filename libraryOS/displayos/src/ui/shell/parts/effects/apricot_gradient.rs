//! apricot-gradient（杏色の流れ）, read as the ground of the boot screen:
//! while Dawn starts, warm colors flow slowly behind its name. Standing
//! still it is a whole picture; it flows only while the start goes on and
//! the motion clock runs, and when the start is done the words say so and
//! the ground brightens a moment and rests.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};
use super::flow;

const NAME: &str = "Kagiroi";
const BEFORE: &str = "起動の前（見本）";
const STARTING: &str = "起動しています（見本）";
const STARTED: &str = "起動しました（見本）";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 116))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let stops = [th.brand, th.brand_low, paint::mix(th.brand, th.card, 0.45)];
    let state = look.state;
    // Done: brighter a moment, then at rest.
    let lift = if state == ShellPartStateV1::Done {
        1.0 - look.out(MOVE_MS, SHOW_MS)
    } else {
        0.0
    };
    flow::ground(
        surface,
        r,
        look,
        &stops,
        state == ShellPartStateV1::Running,
        lift,
    );
    let pad = scaled(&th, 18);
    let name = th.text(20, th.ink).semibold();
    let cy = r.y + r.h / 2 - scaled(&th, 8);
    let _ = paint::text(
        surface,
        r.x + pad,
        th.text_top(cy, 20),
        name,
        NAME,
        r.w - pad * 2,
    );
    let note_cy = cy + scaled(&th, 24);
    let note = |color| th.text(12, color);
    let clip = ShellRect {
        x: r.x + pad,
        y: note_cy - scaled(&th, 10),
        w: r.w - pad * 2,
        h: scaled(&th, 20),
    };
    match state {
        ShellPartStateV1::Done => kit::text_swap(
            surface,
            clip,
            clip.x,
            th.text_top(note_cy, 12),
            Some((STARTING, note(th.ink_soft))),
            (STARTED, note(th.ink_soft)),
            look.out(0, MOVE_MS),
            SWAP_PX * th.font_scale as f32 / 100.0,
            th.card,
        ),
        _ => {
            let words = if state == ShellPartStateV1::Running {
                STARTING
            } else {
                BEFORE
            };
            let _ = kit::text_in(
                surface,
                clip,
                clip.x,
                th.text_top(note_cy, 12),
                note(th.ink_soft),
                words,
            );
        }
    }
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done => look.within(MOVE_MS + SHOW_MS),
        _ => false,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "apricot-gradient",
    group: ShellPartGroupV1::Effects,
    name: "杏色の流れ",
    role: "起動の画面の地。起動している間だけ暖かい色がゆっくり流れ、止まっていても一枚の絵になっている。起動が済むと言葉が替わり、地が一度明るくなって止まる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: 4_000,
    ..PartV1::BASE
};
