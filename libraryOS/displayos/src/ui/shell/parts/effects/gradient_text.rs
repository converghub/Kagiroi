//! gradient-text（色の流れる文字）, read as the title of a view: the name
//! of what the view shows, in two colors that meet across it. While the
//! view is being made ready the colors flow along the letters slowly; at
//! rest, and with motion off, the title is still and whole.

use super::super::super::layout::ShellRect;
use super::super::super::motion::FLOW_MS;
use super::super::super::paint::Surface;
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

const TITLE: &str = "部品の一覧";
const NOTE: &str = "見出し（見本）";

/// The colors go along the title once in this time: faster than a ground,
/// since the title is short.
const ROUND_MS: u64 = FLOW_MS / 3;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 240), scaled(th, 64))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let flowing = look.state == ShellPartStateV1::Running && look.clock_ms != 0;
    let shift = if flowing {
        (look.clock_ms % ROUND_MS) as f32 / ROUND_MS as f32
    } else {
        0.0
    };
    let px = 24;
    let style = th.text(px, th.ink).semibold();
    let cy = r.y + scaled(&th, 22);
    if look.state == ShellPartStateV1::Disabled {
        let _ = kit::text_in(
            surface,
            r,
            r.x,
            th.text_top(cy, px),
            th.text(px, th.ink_dim).semibold(),
            TITLE,
        );
    } else {
        let _ = kit::text_gradient(
            surface,
            r,
            r.x,
            th.text_top(cy, px),
            style,
            TITLE,
            th.brand,
            look.live,
            shift,
        );
    }
    let _ = kit::text_in(
        surface,
        r,
        r.x,
        th.text_top(cy + scaled(&th, 26), 11),
        th.text(11, th.ink_faint),
        NOTE,
    );
}

fn moving(look: &PartLook) -> bool {
    look.state == ShellPartStateV1::Running && look.clock_ms != 0 && !look.at_rest_now()
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "gradient-text",
    group: ShellPartGroupV1::Effects,
    name: "色の流れる文字",
    role: "画面の見出し。二つの色が文字の上で出会う。画面を用意している間だけ色が文字に沿ってゆっくり流れ、止まっていても二色の見出しとして完成している",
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
