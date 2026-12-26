//! spinner（回る印）: work that is going on, in two forms: eight rays whose
//! strongest goes round, and a ring with a bright arc. They turn only while
//! there is work; when it ends they go and a check, or a cross, is drawn
//! stroke by stroke in their place.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, kit, scaled,
};

/// What a spinner is doing, as its look says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Spin {
    /// Not started: the rays still and faint.
    Waiting,
    /// Turning, on the motion clock (`None`: one still frame).
    Turning(Option<u64>),
    /// The work ended: the rays go `t` (eased) of the way, and the mark is
    /// drawn `drawn` of the way.
    Ended { mark: kit::Mark, t: f32, drawn: f32 },
}

impl Spin {
    /// What a spinner shows in `look`.
    pub(in super::super) fn of(look: &PartLook) -> Self {
        match look.state {
            ShellPartStateV1::Running => {
                Self::Turning((look.clock_ms != 0).then_some(look.clock_ms))
            }
            ShellPartStateV1::Done | ShellPartStateV1::Failed => Self::Ended {
                mark: if look.state == ShellPartStateV1::Done {
                    kit::Mark::Check
                } else {
                    kit::Mark::Cross
                },
                t: look.out(0, MOVE_MS),
                drawn: kit::mark_drawn(look),
            },
            _ => Self::Waiting,
        }
    }

    /// True while it changes from frame to frame in `look`.
    pub(in super::super) fn moving(look: &PartLook) -> bool {
        match look.state {
            ShellPartStateV1::Running => look.clock_ms != 0,
            ShellPartStateV1::Done | ShellPartStateV1::Failed => {
                look.within(MOVE_MS.max(kit::MARK_MS))
            }
            _ => false,
        }
    }
}

/// The color of the mark that replaces a spinner.
pub(in super::super) fn mark_color(th: &ShellThemeV1, mark: kit::Mark) -> Rgb {
    match mark {
        kit::Mark::Check => th.ok,
        kit::Mark::Cross => th.attention,
    }
}

/// Eight rays `size` across round (`cx`, `cy`), as `spin` says.
pub(in super::super) fn draw_rays(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    spin: Spin,
    ink: Rgb,
) {
    let th = surface.th;
    match spin {
        Spin::Waiting => {
            kit::rays(surface, cx, cy, size, th.ink_dim, None, 0.0);
        }
        Spin::Turning(clock) => kit::rays(surface, cx, cy, size, ink, clock, 0.0),
        Spin::Ended { mark, t, drawn } => {
            kit::rays(surface, cx, cy, size, ink, None, t);
            let box_size = size + 2.0;
            kit::mark(
                surface,
                cx - box_size / 2.0,
                cy - box_size / 2.0,
                box_size,
                mark,
                drawn,
                mark_color(&th, mark),
            );
        }
    }
}

/// A ring `size` across round (`cx`, `cy`), as `spin` says.
pub(in super::super) fn draw_ring(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    size: f32,
    spin: Spin,
) {
    let th = surface.th;
    let radius = size / 2.0 - 1.0;
    let thick = (size * 1.5 / 14.0).max(1.0);
    // The track stays well under the arc in every look, the strong lines
    // of Contrast included.
    let track = (th.line, th.line_alpha.saturating_mul(2).clamp(40, 90));
    match spin {
        // A ring that waits is its track alone.
        Spin::Waiting => paint::ring(surface, cx, cy, radius, thick, track.0, track.1),
        Spin::Turning(clock) => {
            kit::ring(surface, cx, cy, radius, thick, track, th.brand, clock, 1.0)
        }
        Spin::Ended { mark, t, drawn } => {
            kit::ring(
                surface,
                cx,
                cy,
                radius,
                thick,
                track,
                th.brand,
                None,
                1.0 - t,
            );
            let box_size = size + 2.0;
            kit::mark(
                surface,
                cx - box_size / 2.0,
                cy - box_size / 2.0,
                box_size,
                mark,
                drawn,
                mark_color(&th, mark),
            );
        }
    }
}

// ---- the sample -------------------------------------------------------------------

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 72), scaled(th, 28))
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let spin = Spin::of(look);
    let size = scaled(&th, 16) as f32;
    let cy = (r.y + r.h / 2) as f32;
    draw_rays(surface, (r.x + r.w / 4) as f32, cy, size, spin, th.ink);
    draw_ring(surface, (r.x + r.w * 3 / 4) as f32, cy, size, spin);
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "spinner",
    group: ShellPartGroupV1::Base,
    name: "回る印",
    role: "作業が続いている間だけ回る。終わると成功か失敗の印に変わる。線 8 本と輪の 2 つの形",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving: Spin::moving,
    play_ms: 4_000,
    ..PartV1::BASE
};
