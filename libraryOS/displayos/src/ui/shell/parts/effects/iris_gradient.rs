//! iris-gradient（菖蒲色の流れ）, read as the ground of an empty view: a
//! view with nothing in it yet says so over cool colors that flow slowly
//! while it is shown and the motion clock runs, so that it reads as
//! waiting, not broken. Standing still it is a whole picture.

use super::super::super::layout::ShellRect;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};
use super::flow;

const TITLE: &str = "まだ記録はありません（見本）";
const NOTE: &str = "KLog2 に記録が書かれると、ここに並びます";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 116))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let stops = [th.brand_low, look.live, paint::mix(look.live, th.card, 0.4)];
    flow::ground(
        surface,
        r,
        look,
        &stops,
        look.state == ShellPartStateV1::Running,
        0.0,
    );
    let pad = scaled(&th, 18);
    let clip = kit::grown(r, -pad);
    let cy = r.y + r.h / 2 - scaled(&th, 10);
    let _ = kit::text_in(
        surface,
        clip,
        clip.x,
        th.text_top(cy, 14),
        th.text(14, th.ink).semibold(),
        TITLE,
    );
    let _ = kit::text_in(
        surface,
        clip,
        clip.x,
        th.text_top(cy + scaled(&th, 24), 12),
        th.text(12, th.ink_soft),
        NOTE,
    );
}

fn moving(look: &PartLook) -> bool {
    look.state == ShellPartStateV1::Running && look.clock_ms != 0 && !look.at_rest_now()
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "iris-gradient",
    group: ShellPartGroupV1::Effects,
    name: "菖蒲色の流れ",
    role: "空の画面の地。中身がまだ無いことを、見せている間だけゆっくり流れる涼しい色の上に書き、壊れていないで待っているとわかるようにする。止まっていても一枚の絵",
    status: ShellPartStatusV1::Done,
    states: &[ShellPartStateV1::Idle, ShellPartStateV1::Running],
    size,
    draw,
    moving,
    play_ms: 4_000,
    ..PartV1::BASE
};
