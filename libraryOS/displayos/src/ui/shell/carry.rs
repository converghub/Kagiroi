//! What the pointer carries over the shell, as the compositor shows it
//! above the windows: a ghost of the carried tab or panel header that
//! follows the pointer, the part of a pane a carried tab would go to, and
//! the line a carried boundary would take.
//!
//! None of this is drawn on the shell's surface. The shell says what is
//! carried and where (`shell_carry`) and draws each piece once into an
//! image of its own (`render_carry_ghost`, `render_carry_zone`), with the
//! same parts and look as the surface; the compositor places the images
//! over the windows and moves them with the pointer. A new image is needed
//! only when what is carried or the zone changes, not when the pointer
//! moves.

use super::alloc::vec::Vec;

use super::config::ShellPanelKindV1;
use super::layout::{CARD_HEAD_H, ShellLayoutV1, ShellRect};
use super::paint::{self, Surface};
use super::panes::{ShellDividerV1, ShellPaneV1, ShellSplitSideV1};
use super::pixels::{Image, Place};
use super::pointer::ShellHitV1;
use super::snapshot::ShellSnapshotV1;
use super::theme::ShellThemeV1;
use super::{dots, panels, views};

/// How opaque a ghost is, of 255: it shows what it carries and lets a
/// little of what it passes over through.
const GHOST_OPACITY: u32 = 225;
/// Strength of the tint over a zone, and of its outline.
const ZONE_TINT: u8 = 40;
const ZONE_LINE: u8 = 210;
/// Thickness of the line a carried boundary would take, and the distance
/// between its dots.
const GUIDE_W: i32 = 9;
const GUIDE_STEP: i32 = 7;
/// Largest ghost drawn, in pixels: a header is as wide as its card.
const GHOST_LIMIT: i64 = 1 << 20;

/// What the pointer carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCarryKindV1 {
    /// A tab: the terminal's (`None`) or a window's.
    Tab(Option<u16>),
    /// A panel, by its header.
    Header(ShellPanelKindV1),
    /// The boundary of a split, by the split.
    Divider(u8),
}

/// What the compositor shows of a carry, in surface coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellCarryV1 {
    pub kind: ShellCarryKindV1,
    /// A tab or a header: where the carried part stands; its ghost is this
    /// rectangle moved by as much as the pointer moved since the press.
    /// A boundary: the line it would take where the pointer is.
    pub ghost: ShellRect,
    /// True when the ghost follows the pointer; false for a boundary's
    /// line, which lies where the split would put it.
    pub follows: bool,
    /// The part of a pane a carried tab would go to, while it is over one.
    pub zone: Option<ShellRect>,
}

/// An image the compositor places. Premultiplied ARGB8888 rows of
/// `pw` x `ph` pixels, shown at `w` x `h`: as it is when `border` is 0,
/// otherwise as nine slices whose middle row and column stretch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCarryImageV1 {
    pub w: i32,
    pub h: i32,
    pub pw: i32,
    pub ph: i32,
    pub border: i32,
    pub px: Vec<u32>,
}

impl ShellCarryImageV1 {
    /// A sign being dragged away from the dock can make the image as tall
    /// as the display. Crop each band independently so the empty space
    /// between them costs neither a texture nor a transfer.
    pub(crate) fn bands(&self, rows: usize) -> Option<heapless::Vec<[i32; 4], 3>> {
        if self.border != 0
            || rows == 0
            || self.w <= 0
            || self.h <= 0
            || (self.w, self.h) != (self.pw, self.ph)
            || (self.w as usize).checked_mul(self.h as usize) != Some(self.px.len())
        {
            return None;
        }
        let mut bands = heapless::Vec::new();
        let width = self.w as usize;
        for end in (1..=self.h as usize).rev().step_by(rows) {
            let y = end.saturating_sub(rows);
            let (mut left, mut right, mut top, mut bottom) = (width, 0, end, y);
            for row in y..end {
                let pixels = &self.px[row * width..(row + 1) * width];
                if let Some(first) = pixels.iter().position(|&p| p != 0) {
                    left = left.min(first);
                    right = right.max(pixels.iter().rposition(|&p| p != 0)? + 1);
                    top = top.min(row);
                    bottom = row + 1;
                }
            }
            if left < right {
                bands
                    .push([
                        left as i32,
                        top as i32,
                        (right - left) as i32,
                        (bottom - top) as i32,
                    ])
                    .ok()?;
            }
        }
        Some(bands)
    }

    /// The pixel shown at (`x`, `y`), `0 <= x < w`, `0 <= y < h`.
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        let pick = |v: i32, shown: i32, own: i32| {
            if self.border == 0 || v < self.border {
                v
            } else if v >= shown - self.border {
                v - (shown - own)
            } else {
                self.border
            }
        };
        let (sx, sy) = (pick(x, self.w, self.pw), pick(y, self.h, self.ph));
        if sx < 0 || sy < 0 || sx >= self.pw || sy >= self.ph {
            return 0;
        }
        self.px
            .get((sy * self.pw + sx) as usize)
            .copied()
            .unwrap_or(0)
    }
}

/// What the pointer carries over the shell of `snap.ui`, laid out as
/// `layout`; `None` while nothing is carried.
pub fn shell_carry(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Option<ShellCarryV1> {
    // Worked out in the shell's own units, told in the surface's pixels.
    let map = layout.pixels();
    carry_in_units(&layout.in_units(), snap).map(|carry| ShellCarryV1 {
        ghost: map.place(carry.ghost),
        zone: carry.zone.map(|zone| map.place(zone)),
        ..carry
    })
}

fn carry_in_units(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Option<ShellCarryV1> {
    let ui = &snap.ui;
    match ui.pressed {
        ShellHitV1::Tab(tab) => {
            let (ghost, _) = views::tab_place(layout, snap, tab)?;
            let zone = match ui.hover {
                ShellHitV1::Zone { pane, side } if tab_lands(snap, tab, pane, side) => {
                    zone_in_units(layout, pane, side)
                }
                _ => None,
            };
            Some(ShellCarryV1 {
                kind: ShellCarryKindV1::Tab(tab),
                ghost,
                follows: true,
                zone,
            })
        }
        ShellHitV1::Header(kind) => {
            let card = layout.panel_rect(kind)?;
            Some(ShellCarryV1 {
                kind: ShellCarryKindV1::Header(kind),
                ghost: ShellRect {
                    h: CARD_HEAD_H.min(card.h),
                    ..card
                },
                follows: true,
                zone: None,
            })
        }
        ShellHitV1::Divider(split) => {
            let ShellHitV1::DividerAt(at, share) = ui.hover else {
                return None;
            };
            if at != split {
                return None;
            }
            let panes = ui.panes?.with_share(split, share)?;
            let (_, dividers) = panes.places(layout.area, layout.theme.gap());
            let divider = dividers.into_iter().flatten().find(|d| d.split == split)?;
            Some(ShellCarryV1 {
                kind: ShellCarryKindV1::Divider(split),
                ghost: guide_rect(&divider),
                follows: false,
                zone: None,
            })
        }
        _ => None,
    }
}

/// True when letting tab `tab` go over `pane` near `side` changes the
/// panes, as `shell_release` would: the terminal alone cannot be split
/// off, and a pane cannot take what it already shows.
fn tab_lands(
    snap: &ShellSnapshotV1,
    tab: Option<u16>,
    pane: u8,
    side: Option<ShellSplitSideV1>,
) -> bool {
    let shows = tab.map_or(ShellPaneV1::Terminal, ShellPaneV1::Window);
    match (snap.ui.panes, side, shows) {
        (None, _, ShellPaneV1::Window(_)) => true,
        (None, _, ShellPaneV1::Terminal) => false,
        (Some(panes), Some(side), _) => panes
            .moved(pane as usize, side, shows)
            .is_some_and(|after| after != panes),
        (Some(panes), None, _) => panes
            .showing(pane as usize, shows)
            .is_some_and(|after| after != panes),
    }
}

/// The part of pane `pane` that a tab let go near `side` goes to: that
/// half, or the whole pane in its middle.
pub fn zone_rect(
    layout: &ShellLayoutV1,
    pane: u8,
    side: Option<ShellSplitSideV1>,
) -> Option<ShellRect> {
    zone_in_units(&layout.in_units(), pane, side).map(|zone| layout.pixels().place(zone))
}

fn zone_in_units(
    layout: &ShellLayoutV1,
    pane: u8,
    side: Option<ShellSplitSideV1>,
) -> Option<ShellRect> {
    let room = if layout.paned() {
        layout.panes.get(pane as usize).copied().flatten()?.rect
    } else if pane == 0 {
        layout.area
    } else {
        return None;
    };
    let (half_w, half_h) = (room.w / 2, room.h / 2);
    Some(match side {
        None => room,
        Some(ShellSplitSideV1::Left) => ShellRect { w: half_w, ..room },
        Some(ShellSplitSideV1::Right) => ShellRect {
            x: room.right() - half_w,
            w: half_w,
            ..room
        },
        Some(ShellSplitSideV1::Top) => ShellRect { h: half_h, ..room },
        Some(ShellSplitSideV1::Bottom) => ShellRect {
            y: room.bottom() - half_h,
            h: half_h,
            ..room
        },
    })
}

/// How far the pointer has to move from the press before a ghost shows.
const CARRY_SLACK: i32 = 3;

/// Draws what the pointer carries on `surface` itself, for a display
/// without a compositor to place the images over its windows: the zone a
/// carried tab would take, the ghost of the tab or header moved by as much
/// as the pointer moved since the press (`moved`), or the line a carried
/// boundary would take. Nothing while nothing is carried.
pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    moved: (i32, i32),
) {
    let Some(carry) = carry_in_units(layout, snap) else {
        return;
    };
    let th = layout.theme;
    let accent = layout.accent;
    if let Some(zone) = carry.zone {
        let radius = th.radius().max(1);
        paint::fill_round_rect(surface, zone, radius, accent, ZONE_TINT);
        paint::stroke_round_rect(surface, zone, radius, accent, ZONE_LINE);
    }
    let lifted = moved.0.abs().max(moved.1.abs()) >= CARRY_SLACK;
    let ghost = ShellRect {
        x: carry.ghost.x + moved.0,
        y: carry.ghost.y + moved.1,
        ..carry.ghost
    };
    let thin = |surface: &mut Surface<'_>, opacity: u8| {
        surface
            .scene
            .as_deref_mut()
            .map(|scene| scene.set_opacity(opacity))
    };
    match carry.kind {
        ShellCarryKindV1::Tab(tab) if lifted => {
            if let Some((_, label)) = views::tab_place(layout, snap, tab) {
                let before = thin(surface, GHOST_OPACITY as u8);
                views::draw_tab_ghost(surface, ghost, tab, label, snap);
                if let Some(before) = before {
                    thin(surface, before);
                }
            }
        }
        ShellCarryKindV1::Header(kind) if lifted => {
            let before = thin(surface, GHOST_OPACITY as u8);
            panels::draw_header_ghost(surface, layout, kind, ghost);
            if let Some(before) = before {
                thin(surface, before);
            }
        }
        ShellCarryKindV1::Divider(_) => {
            let r = carry.ghost;
            let along = r.w.max(r.h);
            let count = (along - 4) / GUIDE_STEP + 1;
            let first = (along - (count - 1) * GUIDE_STEP) / 2;
            for k in 0..count.max(0) {
                let t = (first + k * GUIDE_STEP) as f32 + 0.5;
                let (x, y) = if r.w >= r.h {
                    (r.x as f32 + t, r.y as f32 + r.h as f32 / 2.0)
                } else {
                    (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + t)
                };
                dots::dot(surface, x, y, 1.5, accent, 0.95);
            }
        }
        _ => {}
    }
}

/// The line a boundary lies on: across the room of its split, through the
/// middle of the gap.
fn guide_rect(divider: &ShellDividerV1) -> ShellRect {
    let (gap, room) = (divider.rect, divider.room);
    if divider.stacked {
        ShellRect {
            x: room.x,
            y: gap.y + gap.h / 2 - GUIDE_W / 2,
            w: room.w,
            h: GUIDE_W,
        }
    } else {
        ShellRect {
            x: gap.x + gap.w / 2 - GUIDE_W / 2,
            y: room.y,
            w: GUIDE_W,
            h: room.h,
        }
    }
}

/// The ghost of `carry`: the carried tab or header as the surface shows
/// it, or the line of dots a boundary would take, at the size of
/// `carry.ghost` (a header's taller by the light it casts below it,
/// `panels::CARRY_GLOW_H`). `None` when there is nothing to draw.
pub fn render_carry_ghost(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    carry: &ShellCarryV1,
) -> Option<ShellCarryImageV1> {
    // The same carry in the shell's own units: its ghost is drawn from that.
    let layout = &layout.in_units();
    let carry = &carry_in_units(layout, snap).filter(|own| own.kind == carry.kind)?;
    let (w, h) = (carry.ghost.w, carry.ghost.h);
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > GHOST_LIMIT {
        return None;
    }
    let local = ShellRect { x: 0, y: 0, w, h };
    let th = layout.theme;
    Some(match carry.kind {
        ShellCarryKindV1::Tab(tab) => {
            let (_, label) = views::tab_place(layout, snap, tab)?;
            image(w, h, th, GHOST_OPACITY, |surface| {
                views::draw_tab_ghost(surface, local, tab, label, snap)
            })
        }
        // The header, and the accent's light it casts below it.
        ShellCarryKindV1::Header(kind) => {
            image(w, h + panels::CARRY_GLOW_H, th, GHOST_OPACITY, |surface| {
                panels::draw_header_ghost(surface, layout, kind, local)
            })
        }
        ShellCarryKindV1::Divider(_) => {
            let accent = layout.accent;
            image(w, h, th, 255, |surface| {
                let along = w.max(h);
                let count = (along - 4) / GUIDE_STEP + 1;
                let first = (along - (count - 1) * GUIDE_STEP) / 2;
                for k in 0..count.max(0) {
                    let t = (first + k * GUIDE_STEP) as f32 + 0.5;
                    let (x, y) = if w >= h {
                        (t, h as f32 / 2.0)
                    } else {
                        (w as f32 / 2.0, t)
                    };
                    dots::dot(surface, x, y, 1.5, accent, 0.95);
                }
            })
        }
    })
}

/// The zone of a carried tab, `w` x `h`: the accent's tint inside the
/// look's rounded corner, with an outline in the accent. A nine-slice
/// image, whatever the zone's size.
pub fn render_carry_zone(layout: &ShellLayoutV1, w: i32, h: i32) -> Option<ShellCarryImageV1> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let th = layout.theme;
    let radius = th.radius().max(1);
    let border = radius + 2;
    let side = border * 2 + 1;
    // `w` x `h` is the zone in the surface's pixels; the image is a square
    // of `side` units at the display's scale.
    let scale = super::scale::shell_scale();
    let side_px = scale.px(side);
    if w < side_px || h < side_px {
        return None;
    }
    let accent = layout.accent;
    let mut zone = image(side, side, th, 255, |surface| {
        let r = ShellRect {
            x: 0,
            y: 0,
            w: side,
            h: side,
        };
        paint::fill_round_rect(surface, r, radius, accent, ZONE_TINT);
        paint::stroke_round_rect(surface, r, radius, accent, ZONE_LINE);
    });
    zone.w = w;
    zone.h = h;
    // The middle row and column stretch; at scale one this is `border`.
    zone.border = (zone.pw - 1) / 2;
    Some(zone)
}

/// Draws a piece twice, over black and over white, and keeps what covers
/// each pixel and how much: over black a pixel is its color times its
/// coverage, over white the coverage shows as how far it falls short of
/// white. `opacity` of 255 thins the whole piece.
pub(super) fn image(
    w: i32,
    h: i32,
    th: ShellThemeV1,
    opacity: u32,
    draw: impl Fn(&mut Surface<'_>),
) -> ShellCarryImageV1 {
    // `w` x `h` is the piece in the shell's units; its pixels are that many
    // units at the display's scale, and it is shown at that size.
    let scale = super::scale::shell_scale();
    let units = (w.max(0), h.max(0));
    let (w, h) = (scale.px(units.0), scale.px(units.1));
    let (uw, uh) = (w as usize, h as usize);
    let mut dark: Vec<u32> = Vec::new();
    let mut light: Vec<u32> = Vec::new();
    dark.resize(uw * uh, 0xFF00_0000);
    light.resize(uw * uh, 0xFFFF_FFFF);
    for buf in [&mut dark, &mut light] {
        if let Some(mut surface) = Surface::sized(buf.as_mut_slice(), units, (uw, uh), th) {
            draw(&mut surface);
        }
    }
    let opacity = opacity.min(255);
    let px = dark
        .iter()
        .zip(light.iter())
        .map(|(&d, &l)| {
            let ch = |v: u32, shift: u32| (v >> shift) & 0xFF;
            let gap: u32 = [16, 8, 0]
                .iter()
                .map(|&s| ch(l, s).saturating_sub(ch(d, s)))
                .sum();
            let a = 255 - (gap / 3).min(255);
            let scale = |v: u32| (v * opacity + 127) / 255;
            let a = scale(a);
            let c = |s: u32| scale(ch(d, s)).min(a);
            (a << 24) | (c(16) << 16) | (c(8) << 8) | c(0)
        })
        .collect();
    ShellCarryImageV1 {
        w,
        h,
        pw: w,
        ph: h,
        border: 0,
        px,
    }
}

/// `image` with the shadow that a sheet at `at` of it, with corners of
/// `radius`, casts around itself; both in the shell's units.
pub(super) fn with_shadow(
    mut image: ShellCarryImageV1,
    at: ShellRect,
    radius: i32,
    strength: f32,
) -> ShellCarryImageV1 {
    let px = |units: i32| super::scale::to_px(units) as f32;
    let mut own = Image {
        w: image.pw.max(0) as usize,
        h: image.ph.max(0) as usize,
        px: core::mem::take(&mut image.px),
    };
    let place = Place::new(px(at.x), px(at.y), px(at.w), px(at.h));
    own.shadow(place, px(radius), (0.0, px(10)), px(22), strength);
    image.px = own.px;
    image
}
