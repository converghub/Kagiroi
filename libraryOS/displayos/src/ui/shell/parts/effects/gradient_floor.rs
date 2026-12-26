//! gradient-floor（下からの光）, read as the light along the bottom of a
//! command at work: while the command runs, light rises from the floor of
//! its block and breathes; when it ends the light turns the color of how
//! it went and sinks away. Without work there is no light.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

const COMMAND: &str = "$ cargo test（見本）";
const IDLE: &str = "まだ流していません";
const RUNNING: &str = "テストを流しています";
const DONE: &str = "1,604 件が通りました";
const FAILED: &str = "3 件が通りませんでした";

/// One breath of the light while the work goes on.
const BREATH_MS: u64 = 2_400;
/// How long the light takes to sink once the work ended.
const SINK_MS: u64 = SHOW_MS * 2;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 96))
}

/// Light from the floor of `r` up to `height`, strongest at the floor.
fn floor_light(
    surface: &mut Surface<'_>,
    r: ShellRect,
    radius: i32,
    height: i32,
    color: Rgb,
    peak: f32,
) {
    if height <= 0 || peak <= 0.0 {
        return;
    }
    let bottom = r.bottom() - radius / 3;
    for k in 0..height {
        let t = k as f32 / height as f32;
        let a = peak * (1.0 - t) * (1.0 - t);
        let y = bottom - 1 - k;
        // Inside the card's rounded floor.
        let inset = if k < radius {
            let d = (radius - k) as f32;
            radius - libm::sqrtf((radius * radius) as f32 - d * d) as i32
        } else {
            0
        };
        paint::blend_rect(
            surface,
            ShellRect {
                x: r.x + inset,
                y,
                w: r.w - inset * 2,
                h: 1,
            },
            color,
            (255.0 * a) as u8,
        );
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let radius = scaled(&th, 8);
    paint::fill_round_rect(surface, r, radius, th.card, 255);
    let full = r.h * 3 / 5;
    let peak = if th.dark() { 0.34 } else { 0.24 };
    match look.state {
        ShellPartStateV1::Running => {
            let breath = if look.clock_ms == 0 {
                1.0
            } else {
                let t = (look.clock_ms % BREATH_MS) as f32 / BREATH_MS as f32;
                0.82 + 0.18 * libm::cosf(core::f32::consts::TAU * t)
            };
            // It rises when the work starts.
            let rise = look.out(0, MOVE_MS);
            floor_light(
                surface,
                r,
                radius,
                // To the nearest pixel: cut off, the light would stand a
                // pixel higher for the one frame of the whole breath.
                libm::roundf(full as f32 * breath * rise) as i32,
                look.live,
                peak,
            );
        }
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            let color = if look.state == ShellPartStateV1::Done {
                th.ok
            } else {
                th.attention
            };
            let sink = 1.0 - look.out(MOVE_MS, SINK_MS);
            let turned = paint::mix(look.live, color, look.out(0, MOVE_MS));
            floor_light(
                surface,
                r,
                radius,
                (full as f32 * sink) as i32,
                turned,
                peak,
            );
        }
        _ => {}
    }
    paint::stroke_round_rect(surface, r, radius, th.line, th.line_alpha.max(24));
    let pad = scaled(&th, 14);
    let clip = kit::grown(r, -pad);
    let mono = th.text(13, th.ink);
    let _ = kit::text_in(surface, clip, clip.x, clip.y, mono, COMMAND);
    let (words, ink) = match look.state {
        ShellPartStateV1::Running => (RUNNING, th.ink_soft),
        ShellPartStateV1::Done => (DONE, th.ink),
        ShellPartStateV1::Failed => (FAILED, th.attention),
        _ => (IDLE, th.ink_faint),
    };
    let _ = kit::text_in(
        surface,
        clip,
        clip.x,
        clip.y + scaled(&th, 24),
        th.text(12, ink),
        words,
    );
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => look.within(MOVE_MS + SINK_MS),
        _ => false,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "gradient-floor",
    group: ShellPartGroupV1::Effects,
    name: "下からの光",
    role: "動いているコマンドの区切りの下から差す光。動いている間は下から光が上がって息をし、終わるとうまくいったか（緑）どうか（注意の色）の色に変わって沈む。何も動いていないと光は無い",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 4_000,
    ..PartV1::BASE
};
