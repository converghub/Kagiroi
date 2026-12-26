//! lagoon-gradient（潟の色の流れ）, read as the ground of the locked
//! screen: the time over calm colors that flow slowly while the screen is
//! locked and the motion clock runs. Before the screen goes dark it dims.
//! Standing still it is a whole picture.

use super::super::super::layout::ShellRect;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};
use super::flow;

const TIME: &str = "21:40";
const LOCKED: &str = "ロックしています（見本）";
const DIMMING: &str = "まもなく画面を消します（見本）";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 116))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let dim = look.state == ShellPartStateV1::Disabled;
    let stops = [th.ok, look.live, paint::mix(th.ok, th.card, 0.5)];
    flow::ground(
        surface,
        r,
        look,
        &stops,
        look.state == ShellPartStateV1::Running,
        0.0,
    );
    if dim {
        paint::fill_round_rect(surface, r, scaled(&th, 10), th.ground, 120);
    }
    let pad = scaled(&th, 18);
    let clip = kit::grown(r, -pad);
    let cy = r.y + r.h / 2 - scaled(&th, 10);
    let ink = if dim { th.ink_soft } else { th.ink };
    let _ = kit::text_in(
        surface,
        clip,
        clip.x,
        th.text_top(cy, 26),
        kit::digits(th.text(26, ink).semibold()),
        TIME,
    );
    let _ = kit::text_in(
        surface,
        clip,
        clip.x,
        th.text_top(cy + scaled(&th, 30), 12),
        th.text(12, th.ink_soft),
        if dim { DIMMING } else { LOCKED },
    );
}

fn moving(look: &PartLook) -> bool {
    look.state == ShellPartStateV1::Running && look.clock_ms != 0 && !look.at_rest_now()
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "lagoon-gradient",
    group: ShellPartGroupV1::Effects,
    name: "潟の色の流れ",
    role: "ロックした画面の地。時刻を、ロックの間だけゆっくり流れる落ち着いた色の上に出す。画面を消す前は暗くなる。止まっていても一枚の絵",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 4_000,
    ..PartV1::BASE
};
