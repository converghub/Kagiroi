//! The home of a desk: the sky by the hour over a sea, both of grains of
//! light, with the time written large in it.
//!
//! The sky, the light in it and the sea are the static layer, drawn from the
//! layout alone: they change with the ten minutes of the day the layout
//! carries (`ShellDeskV1::step`), and nothing here moves by itself. The time,
//! the date and the field are the value layer. Every measure is of the
//! 1280 x 720 the home was drawn at and grows with the surface, so the same
//! number of grains covers every display.

use super::config::ShellLightV1;
use super::dots;
use super::format;
use super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::paint::{self, Rgb, Surface};
use super::pointer::{ShellHitV1, ShellToolV1, Touch};
use super::snapshot::ShellSnapshotV1;
use super::theme::ShellThemeV1;
use super::widgets::{self, Icon};
use alloc::vec::Vec;

/// Minutes between two skies.
const STEP_MIN: u64 = 10;
/// The sky while the desktop does not know the time: nine in the evening.
const STEP_UNKNOWN: u8 = 126;

/// Where the dock stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellDockPlaceV1 {
    Left,
    #[default]
    Bottom,
    Right,
}

impl ShellDockPlaceV1 {
    pub const ALL: [Self; 3] = [Self::Left, Self::Bottom, Self::Right];

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Left => "左",
            Self::Bottom => "下",
            Self::Right => "右",
        }
    }
}

/// What a layout knows of the desk it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDeskV1 {
    /// Which ten minutes of the day the sky shows, 0 to 143.
    pub step: u8,
    /// Where the dock stands and how much of the surface it keeps free, in
    /// the shell's units; 0 while it hides by itself.
    pub place: ShellDockPlaceV1,
    pub room: u8,
}

impl ShellDeskV1 {
    /// The desk at a wall clock (0 while it is not known), that many minutes
    /// from UTC.
    pub fn at(
        wall_clock_s: u64,
        utc_offset_min: i16,
        (place, room): (ShellDockPlaceV1, u8),
    ) -> Self {
        let step = if wall_clock_s == 0 {
            STEP_UNKNOWN
        } else {
            let local = format::local_seconds(wall_clock_s, utc_offset_min);
            (local % 86_400 / (STEP_MIN * 60)) as u8
        };
        Self { step, place, room }
    }

    pub(super) fn hour(self) -> f32 {
        f32::from(self.step) * STEP_MIN as f32 / 60.0
    }
}

/// Where the dock stands and the room it keeps free: none when it is not
/// always there.
pub fn shell_dock_room(dock: &super::dock_set::ShellDockSetV1) -> (ShellDockPlaceV1, u8) {
    let room = match dock.show {
        super::dock_set::ShellDockShowV1::Always => dock.size + super::app_dock::SHELL_DOCK_AROUND,
        _ => 0,
    };
    (dock.place, room)
}

/// The look of what stands on the sky itself. The sky is dark at every hour,
/// so its ink is light in every preset; the letters and shapes stay the
/// chosen look's.
pub(super) fn over_sky(th: &ShellThemeV1) -> ShellThemeV1 {
    let ink = if paint::luminance(th.ground) > 0.5 {
        ShellThemeV1::MIDNIGHT
    } else {
        *th
    };
    ShellThemeV1 {
        ground: ink.ground,
        bar: [0x0B, 0x0D, 0x1A],
        tile: ink.tile,
        card: ink.card,
        line: ink.line,
        ink: ink.ink,
        // Fainter inks would not read over the light on the horizon.
        ink_soft: paint::mix(ink.ink_soft, ink.ink, 0.45),
        ink_faint: paint::mix(ink.ink_faint, ink.ink, 0.35),
        ink_dim: ink.ink_dim,
        ok: ink.ok,
        attention: ink.attention,
        line_alpha: ink.line_alpha,
        edge_alpha: ink.edge_alpha,
        ..*th
    }
}

/// The sky by the hour: its top, the horizon and its light.
const SKY: [(f32, Rgb, Rgb, Rgb); 10] = [
    (
        0.0,
        [0x04, 0x05, 0x0C],
        [0x12, 0x1A, 0x38],
        [0xAE, 0xBF, 0xFF],
    ),
    (
        4.5,
        [0x07, 0x08, 0x16],
        [0x2B, 0x1C, 0x40],
        [0xC7, 0xA4, 0xE8],
    ),
    (
        6.0,
        [0x12, 0x0F, 0x28],
        [0x8C, 0x3B, 0x45],
        [0xFF, 0xB2, 0x7A],
    ),
    (
        8.0,
        [0x0C, 0x19, 0x30],
        [0x4D, 0x6A, 0x86],
        [0xFF, 0xE2, 0xB0],
    ),
    (
        12.0,
        [0x0A, 0x1C, 0x33],
        [0x2C, 0x6A, 0x92],
        [0xFF, 0xF8, 0xE6],
    ),
    (
        15.5,
        [0x0D, 0x1A, 0x30],
        [0x62, 0x66, 0x7A],
        [0xFF, 0xE0, 0xA6],
    ),
    (
        17.5,
        [0x15, 0x0F, 0x29],
        [0xA8, 0x3C, 0x2C],
        [0xFF, 0x93, 0x50],
    ),
    (
        19.0,
        [0x0B, 0x0A, 0x1D],
        [0x4A, 0x20, 0x48],
        [0xE0, 0x8A, 0xD0],
    ),
    (
        21.0,
        [0x05, 0x06, 0x0F],
        [0x17, 0x1C, 0x3E],
        [0xB4, 0xC2, 0xFF],
    ),
    (
        24.0,
        [0x04, 0x05, 0x0C],
        [0x12, 0x1A, 0x38],
        [0xAE, 0xBF, 0xFF],
    ),
];

fn sky(hour: f32) -> [Rgb; 3] {
    let at = SKY
        .iter()
        .position(|row| row.0 > hour)
        .unwrap_or(SKY.len() - 1)
        .max(1);
    let (a, b) = (&SKY[at - 1], &SKY[at]);
    let t = (hour - a.0) / (b.0 - a.0);
    [
        paint::mix(a.1, b.1, t),
        paint::mix(a.2, b.2, t),
        paint::mix(a.3, b.3, t),
    ]
}

/// The light the shell stands in, as the sky takes it: at dawn's the hour
/// alone colors it, the others lie over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Air {
    pub(super) light: ShellLightV1,
    /// The light's glows, low, outer and high; `None` without a light.
    pub(super) glows: Option<[Rgb; 3]>,
}

impl Air {
    pub(super) fn of(layout: &ShellLayoutV1) -> Self {
        Self {
            light: layout.light,
            glows: layout.glows,
        }
    }

    /// The top, the horizon and the light of the sky at `hour`.
    fn sky(&self, hour: f32) -> [Rgb; 3] {
        let [top, low, light] = sky(hour);
        let gray = |c: Rgb| [(paint::luminance(c) * 255.0) as u8; 3];
        let glow = self.glows.unwrap_or([gray(low); 3]);
        match self.light {
            ShellLightV1::Dawn => [top, low, light],
            // Without a light of its own the sky has no color either.
            ShellLightV1::Off => [
                paint::mix(top, gray(top), 0.9),
                paint::mix(low, gray(low), 0.9),
                paint::mix(light, gray(light), 0.8),
            ],
            // A cold sky under the curtains.
            ShellLightV1::Aurora => [
                paint::mix(top, [2, 10, 18], 0.4),
                paint::mix(low, paint::mix(glow[1], [0; 3], 0.62), 0.5),
                paint::mix(light, [0xBF, 0xF2, 0xE4], 0.5),
            ],
            // What is left of a fire, along the horizon.
            ShellLightV1::Ember => [
                paint::mix(top, [18, 6, 12], 0.55),
                paint::mix(low, paint::mix(glow[1], [0; 3], 0.42), 0.6),
                paint::mix(light, [0xFF, 0xA8, 0x74], 0.65),
            ],
            ShellLightV1::Custom => [
                paint::mix(top, paint::mix(glow[2], [0; 3], 0.86), 0.5),
                paint::mix(low, paint::mix(glow[1], [0; 3], 0.55), 0.55),
                paint::mix(light, paint::mix(glow[0], WHITE, 0.45), 0.55),
            ],
        }
    }

    /// What the light adds to the sky at `u` (from the left, the width being
    /// 1280) and `up` (from the horizon, its height being 1): how strong a
    /// grain is there, and its color.
    fn veil(&self, u: f32, up: f32, hour: f32) -> (f32, Rgb) {
        let Some(glow) = self.glows else {
            return (0.0, [0; 3]);
        };
        // Faint by day, when the sky itself is bright.
        let dark = 1.0 - 0.72 * dots::clamp01(1.0 - libm::fabsf(hour - 12.0) / 6.5);
        match self.light {
            // Two curtains: a sharp lower edge that winds, and rays that fade
            // upward from it, green below and violet above.
            ShellLightV1::Aurora => {
                let mut out = 0.0f32;
                for (at, (base, wide, slow)) in [(0.40, 0.085, 0.0053), (0.62, 0.06, 0.0041)]
                    .into_iter()
                    .enumerate()
                {
                    let shift = at as f32 * 2.1 + 0.6;
                    let edge = base
                        + wide * libm::sinf(u * slow + shift)
                        + wide * 0.42 * libm::sinf(u * slow * 2.7 - shift * 1.7);
                    let over = up - edge;
                    let fall = if over >= 0.0 {
                        libm::expf(-over / 0.17)
                    } else {
                        libm::expf(-(over / 0.022) * (over / 0.022))
                    };
                    let rays =
                        0.55 + 0.45 * libm::sinf(u * 0.083 + 3.1 * libm::sinf(u * 0.0117 + shift));
                    // It comes and goes along its length.
                    let length = 0.35
                        + 0.65 * dots::clamp01(0.5 + 0.8 * libm::sinf(u * 0.0034 + shift * 2.3));
                    out += fall * rays * length * if at == 0 { 0.95 } else { 0.5 };
                }
                let color = paint::mix(
                    paint::mix(glow[1], WHITE, 0.22),
                    paint::mix(glow[2], glow[0], 0.45),
                    dots::clamp01((up - 0.42) / 0.45),
                );
                (dots::clamp01(out) * dark, color)
            }
            // A bank of embers over the horizon, and a few that rise.
            ShellLightV1::Ember => {
                let bank = libm::expf(-up / 0.10)
                    * (0.5 + 0.35 * libm::sinf(u * 0.0062 + 0.7) + 0.2 * libm::sinf(u * 0.017));
                let (col, row) = ((u / 6.4) as i32, (up * 66.0) as i32);
                let spark = dots::hash(col.wrapping_mul(7), row.wrapping_add(401));
                let rises = if spark > 0.9965 {
                    dots::clamp01(1.15 - up * 1.25) * 0.85
                } else {
                    0.0
                };
                (
                    dots::clamp01(bank.max(rises)) * (0.35 + 0.65 * dark),
                    paint::mix(glow[1], [0xFF, 0xC0, 0x7E], dots::clamp01(1.0 - up * 3.0)),
                )
            }
            ShellLightV1::Custom => (
                libm::expf(-up / 0.2) * 0.45 * dark,
                paint::mix(glow[0], glow[1], up),
            ),
            ShellLightV1::Dawn | ShellLightV1::Off => (0.0, [0; 3]),
        }
    }
}

/// The measures of one home: a unit of the drawing on this surface, the
/// horizon, and the sun or the moon.
struct Scene {
    k: f32,
    w: f32,
    h: f32,
    /// The left edge the time and what stands under it keep to: clear of a
    /// dock at that side.
    left: f32,
    horizon: f32,
    day: bool,
    orb: (f32, f32),
    orb_r: f32,
}

fn scene(layout: &ShellLayoutV1, hour: f32) -> Scene {
    let (w, h) = (layout.w as f32, layout.h as f32);
    // The smaller of the two measures, so that nothing leaves a tall or a
    // wide surface.
    let k = (w / 1280.0).min(h / 720.0);
    let horizon = libm::floorf(h * 424.0 / 720.0);
    let day = (6.0..18.0).contains(&hour);
    let t = if day {
        (hour - 6.0) / 12.0
    } else {
        (hour + 6.0) % 24.0 / 12.0
    };
    let rise = libm::sinf(core::f32::consts::PI * t) * (300.0 * k).min(horizon - 60.0 * k);
    let dock = layout.desk.map_or(0.0, |desk| match desk.place {
        ShellDockPlaceV1::Left => f32::from(desk.room),
        _ => 0.0,
    });
    Scene {
        left: (LEFT * k).max(if dock > 0.0 {
            dock + LEFT * k * 0.45
        } else {
            0.0
        }),
        k,
        w,
        h,
        horizon,
        day,
        orb: (w * (0.55 + 0.38 * t), horizon - 14.0 * k - rise),
        orb_r: 44.0 * k,
    }
}

const WHITE: Rgb = [255; 3];
/// Half the height of an equilateral triangle on a side of one: rows of
/// grains stand this far apart, so every grain has six neighbors.
const ROW: f32 = 0.866;

/// The static layer of a desk: the sky, its light and the sea. `covered` is
/// a place something opaque takes: no grain is drawn there.
pub(super) fn draw_sky(surface: &mut Surface<'_>, layout: &ShellLayoutV1, desk: ShellDeskV1) {
    let covered = if layout.sea_lies_open() {
        ShellRect::EMPTY
    } else {
        // The rounded corners show what is behind them.
        let r = layout.main;
        let inset = layout.theme.radius().min(r.w / 2).min(r.h / 2);
        ShellRect {
            x: r.x + inset / 3,
            y: r.y + inset / 3,
            w: (r.w - inset * 2 / 3).max(0),
            h: (r.h - inset * 2 / 3).max(0),
        }
    };
    let hidden = |x: f32, y: f32| covered.contains(x as i32, y as i32);
    let hour = desk.hour();
    let air = Air::of(layout);
    let [top, low, light] = air.sky(hour);
    let s = scene(layout, hour);
    let whole = ShellRect {
        x: 0,
        y: 0,
        w: layout.w,
        h: layout.h,
    };
    grounds(surface, whole, s.horizon as i32, top, low);

    // The sky: grains near the light, along the horizon, and at night the
    // stars. A ring of brighter and darker grains goes out from the light.
    let pitch = 6.4 * s.k;
    let mut row = 0;
    let mut y = TOP_H as f32 * 0.9;
    while y < s.horizon - 3.0 * s.k {
        let deep = libm::powf(y / s.horizon, 5.0);
        // They come out from under the top bar, not at a line below it.
        let under_bar = seen(y / TOP_H as f32, 0.8, 1.9);
        let mut col = 0;
        let mut x = (row % 2) as f32 * pitch / 2.0;
        while x < s.w {
            let (dx, dy) = ((x - s.orb.0) / s.k, (y - s.orb.1) / s.k);
            let far = libm::sqrtf(dx * dx + dy * dy);
            let near = libm::expf(-far / 115.0);
            let along = deep * libm::expf(-libm::fabsf(dx) / 430.0);
            // The rings fade with the light that makes them: far along the
            // horizon an even glow is left, not the feet of the rings.
            let ring = libm::cosf(far * 0.16) * libm::expf(-far / 240.0);
            let mut v = (near * 1.05 + along * 0.62) * (0.775 + 0.225 * ring);
            let chance = dots::hash(col, row);
            // No star stands in the figures of the clock.
            if !s.day && chance > 0.9975 && !figures_place(&s).contains(x as i32, y as i32) {
                v = v.max(0.75 * chance);
            }
            let (more, tone) = air.veil(x / s.w * 1280.0, 1.0 - y / s.horizon, hour);
            let all = v + more * (1.0 - v.min(1.0) * 0.6);
            let strength = dots::clamp01(0.3 + all) * seen(all, 0.03, 0.13) * under_bar;
            if far >= s.orb_r / s.k + 5.0 && strength >= FAINTEST && !hidden(x, y) {
                let color = paint::mix(low, light, 0.25 + v);
                dots::grain(
                    surface,
                    x,
                    y,
                    pitch * (0.07 + 0.34 * all.min(1.0)),
                    paint::mix(color, tone, more / (more + v).max(0.01)),
                    strength,
                );
            }
            x += pitch;
            col += 1;
        }
        y += pitch * ROW;
        row += 1;
    }

    // The sun, or a crescent of the moon: rows of grains even about its
    // middle. The ones the edge cuts are smaller, so that it is round.
    let grain = 4.0 * s.k;
    let r = s.orb_r;
    let (rows, cols) = ((r / (grain * ROW)) as i32 + 1, (r / grain) as i32 + 1);
    let within =
        |r: f32, x: f32, y: f32| dots::clamp01((r - libm::sqrtf(x * x + y * y)) / grain + 0.5);
    for row in -rows..=rows {
        let y = row as f32 * grain * ROW;
        for col in -cols..=cols {
            let x = (col as f32 + (row & 1) as f32 / 2.0) * grain;
            let shade = if s.day {
                0.0
            } else {
                within(r * 0.86, x - 17.0 * s.k, y + 9.0 * s.k)
            };
            let full = within(r, x, y) * (1.0 - shade);
            let at = (s.orb.0 + x, s.orb.1 + y);
            if full < 0.12 || at.1 > s.horizon - 2.0 * s.k || hidden(at.0, at.1) {
                continue;
            }
            dots::grain(
                surface,
                at.0,
                at.1,
                grain * (0.18 + 0.28 * full),
                paint::mix(light, WHITE, 0.35 + 0.4 * (1.0 - (y + r) / (2.0 * r))),
                0.4 + 0.6 * full,
            );
        }
    }

    // The sea: rows of grains that come nearer, the light's path on them.
    let phase = sea_phase(desk);
    let tone = paint::mix(top, low, 0.75);
    let mut water = Water::new();
    for row in 0..SEA_ROWS {
        let own = SeaRow::of(&s, row);
        for col in 0..own.grains(&s) {
            let grain = own.grain(&s, phase, col);
            let v = grain.v.min(1.0);
            if SeaGrain::strength(v) >= FAINTEST && !hidden(grain.x, grain.y) {
                let ink = paint::mix(tone, light, 0.22 + grain.glint * 0.8);
                water.grain(surface, &own, &grain, v, ink);
            }
        }
    }
    water.settle(surface);
}

/// How much is seen of a grain of strength `v`: nothing at `from`, all of it
/// at `to`. A field of them has no edge so.
fn seen(v: f32, from: f32, to: f32) -> f32 {
    let t = dots::clamp01((v - from) / (to - from));
    t * t * (3.0 - 2.0 * t)
}

/// A fainter grain is not drawn.
const FAINTEST: f32 = 0.03;

const SEA_ROWS: i32 = 56;

fn sea_phase(desk: ShellDeskV1) -> f32 {
    f32::from(desk.step) * 3.7
}

/// A row of the sea's grains: how near it is (0 at the horizon, 1 under the
/// lower edge), where it lies and how far its grains stand apart.
struct SeaRow {
    row: i32,
    near: f32,
    y: f32,
    pitch: f32,
}

/// One grain of the sea at rest.
struct SeaGrain {
    x: f32,
    y: f32,
    /// How strong it is, and how much of that is the light's path.
    v: f32,
    glint: f32,
}

impl SeaGrain {
    /// How large a grain of strength `v` is where they stand `pitch` apart.
    fn radius(pitch: f32, v: f32) -> f32 {
        pitch * (0.07 + 0.28 * v.max(0.0))
    }

    /// How opaque it is: in the troughs they sink away.
    fn strength(v: f32) -> f32 {
        dots::clamp01(0.28 + v * 0.8) * seen(v, -0.01, 0.08)
    }
}

/// The grains of the sea as they are drawn. The waves bring its rows
/// together in places: the bright ones wait for the faint ones, so that no
/// faint one lies on a bright one.
struct Water {
    bright: Vec<(f32, f32, f32, Rgb, f32)>,
}

impl Water {
    /// From this strength on a grain is a bright one.
    const BRIGHT: f32 = 0.3;

    fn new() -> Self {
        Self { bright: Vec::new() }
    }

    /// `grain` of `row`, `v` strong.
    fn grain(
        &mut self,
        surface: &mut Surface<'_>,
        row: &SeaRow,
        grain: &SeaGrain,
        v: f32,
        ink: Rgb,
    ) {
        let (radius, strength) = (SeaGrain::radius(row.pitch, v), SeaGrain::strength(v));
        if v < Self::BRIGHT {
            dots::grain(surface, grain.x, grain.y, radius, ink, strength);
        } else {
            self.bright.push((grain.x, grain.y, radius, ink, strength));
        }
    }

    fn settle(self, surface: &mut Surface<'_>) {
        for (x, y, radius, ink, strength) in self.bright {
            dots::grain(surface, x, y, radius, ink, strength);
        }
    }
}

impl SeaRow {
    fn of(s: &Scene, row: i32) -> Self {
        let near = row as f32 / SEA_ROWS as f32;
        Self {
            row,
            near,
            y: s.horizon + 3.0 * s.k + (s.h - s.horizon) * libm::powf(near, 1.5),
            pitch: (4.4 + 9.0 * near) * s.k,
        }
    }

    /// Where its first grain stands.
    fn from(&self) -> f32 {
        (self.row % 2) as f32 * self.pitch / 2.0
    }

    /// How many grains it has.
    fn grains(&self, s: &Scene) -> i32 {
        libm::ceilf((s.w + self.pitch - self.from()) / self.pitch) as i32
    }

    fn grain(&self, s: &Scene, phase: f32, col: i32) -> SeaGrain {
        let (near, r) = (self.near, self.row as f32);
        let x = self.from() + col as f32 * self.pitch;
        let u = x / s.k;
        let wave = libm::sinf(u * 0.021 / (0.35 + near) + phase + r * 0.7)
            + libm::sinf(u * 0.008 / (0.3 + near) - phase * 0.6 + r * 1.9);
        let across = (x - s.orb.0) / ((15.0 + 150.0 * near) * s.k);
        let glint = libm::expf(-across * across)
            * if dots::hash(col, self.row + 977) > 0.34 {
                1.0
            } else {
                0.2
            }
            * (0.98 - 0.3 * near);
        SeaGrain {
            x,
            y: self.y + wave * (1.0 + 3.4 * near) * s.k,
            v: 0.14 + 0.1 * wave + 0.06 * (1.0 - near) + glint * (0.62 + 0.3 * wave),
            glint,
        }
    }
}

// ---- a wave on the sea ---------------------------------------------------------

/// How long the rings from a press on the sea run.
pub(super) const WAVE_MS: u64 = 2_600;
/// How far they get, in rows of grains, and how far one follows another.
const WAVE_REACH: f32 = 34.0;
const WAVE_APART: f32 = 5.2;

/// The rings of light that go out over the water from where it was pressed:
/// a circle on the sea, so an ellipse to who looks over it.
struct Wave {
    /// The press on the water: across, in grains from the middle of the
    /// view, and out, in rows.
    at: (f32, f32),
    /// How far the first ring is, and how strong all of them still are.
    front: f32,
    left: f32,
}

/// The part of the surface the sea takes.
pub(super) fn sea_rect(layout: &ShellLayoutV1) -> ShellRect {
    let y = scene(layout, 0.0).horizon as i32;
    ShellRect {
        x: 0,
        y,
        w: layout.w,
        h: (layout.h - y).max(0),
    }
}

/// Whether a press at (`x`, `y`) is on the sea of the home.
pub(super) fn on_sea(layout: &ShellLayoutV1, x: i32, y: i32) -> bool {
    layout.desk.is_some()
        && layout.view == super::pointer::ShellViewV1::Home
        && sea_rect(layout).contains(x, y)
}

impl Wave {
    /// The wave from the last press while it runs.
    fn of(s: &Scene, snap: &ShellSnapshotV1) -> Option<Self> {
        let press = snap.ui.ripple.filter(|press| press.sea)?;
        let age = snap.anim_ms.checked_sub(press.at_ms)?;
        if snap.anim_ms == 0 || age >= WAVE_MS {
            return None;
        }
        // The press is kept in the surface's pixels.
        let scale = super::scale::shell_scale();
        let (x, y) = (
            scale.units(i32::from(press.x)) as f32,
            scale.units(i32::from(press.y)) as f32,
        );
        let deep = ((y - s.horizon - 3.0 * s.k) / (s.h - s.horizon)).max(0.0);
        let row = libm::powf(deep, 1.0 / 1.5) * SEA_ROWS as f32;
        let t = age as f32 / WAVE_MS as f32;
        Some(Self {
            at: (Self::across(s, x, row / SEA_ROWS as f32), row),
            // Water carries it on at nearly one pace.
            front: WAVE_REACH * (1.0 - libm::powf(1.0 - t, 1.6)),
            left: (1.0 - t) * (1.0 - t),
        })
    }

    /// How many grains a point of a row is from the middle of the view.
    fn across(s: &Scene, x: f32, near: f32) -> f32 {
        (x - s.w / 2.0) / ((4.4 + 9.0 * near) * s.k)
    }

    /// How high the water stands `far` from the press: the first ring and
    /// two fainter ones after it, with the troughs between them.
    fn height(&self, far: f32) -> f32 {
        let behind = self.front - far;
        if !(-WAVE_APART * 0.5..WAVE_APART * 2.75).contains(&behind) {
            return 0.0;
        }
        let ring = libm::cosf(behind / WAVE_APART * core::f32::consts::TAU);
        let fades = if behind < 0.0 {
            // It rises from still water.
            1.0 + behind / (WAVE_APART * 0.5)
        } else {
            1.0 - behind / (WAVE_APART * 2.75)
        };
        // The same light goes around a longer ring.
        ring * fades * self.left / (1.0 + far * 0.035)
    }
}

/// The grains the wave passes, over the still ones and in their places:
/// what rises catches the light, what sinks loses it.
pub(super) fn draw_wave(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    desk: ShellDeskV1,
    snap: &ShellSnapshotV1,
) {
    let hour = desk.hour();
    let s = scene(layout, hour);
    let Some(wave) = Wave::of(&s, snap) else {
        return;
    };
    let [top, low, light] = Air::of(layout).sky(hour);
    let (phase, tone) = (sea_phase(desk), paint::mix(top, low, 0.75));
    let deep = paint::mix(top, [3, 3, 8], 0.5);
    let reach = wave.front + WAVE_APART * 0.5;
    let first = libm::floorf(wave.at.1 - reach).max(0.0) as i32;
    let last = (libm::ceilf(wave.at.1 + reach) as i32).min(SEA_ROWS - 1);
    let mut water = Water::new();
    for row in first..=last {
        let own = SeaRow::of(&s, row);
        let out = (row as f32 - wave.at.1) * ROW;
        let wide = libm::sqrtf((reach * reach - out * out).max(0.0));
        // Which of its grains the rings can touch.
        let middle = wave.at.0 * own.pitch + s.w / 2.0;
        let col = |x: f32| (x - own.from()) / own.pitch;
        let from = libm::floorf(col(middle - wide * own.pitch)).max(0.0) as i32;
        let to = (libm::ceilf(col(middle + wide * own.pitch)) as i32).min(own.grains(&s) - 1);
        for col in from..=to {
            let x = own.from() + col as f32 * own.pitch;
            let aside = Wave::across(&s, x, own.near) - wave.at.0;
            let height = wave.height(libm::sqrtf(aside * aside + out * out));
            if libm::fabsf(height) < 0.02 {
                continue;
            }
            let grain = own.grain(&s, phase, col);
            let still = grain.v.clamp(0.0, 1.0);
            // The path of the light throws more of it back.
            let v = (grain.v + height * (0.62 + 0.5 * grain.glint)).clamp(0.0, 1.25);
            let lit = paint::mix(
                tone,
                light,
                (0.22 + grain.glint * 0.8 + height * 0.9).clamp(0.0, 1.0),
            );
            let ink = if height < 0.0 {
                paint::mix(lit, deep, (-height * 1.4).min(0.8))
            } else {
                lit
            };
            // Never smaller than the still one it lies over.
            water.grain(surface, &own, &grain, v.max(still), ink);
        }
    }
    water.settle(surface);
}

/// The colors behind the grains of the picture in `place`, whose horizon is
/// that far under its top, in bands finer than their own steps.
fn grounds(surface: &mut Surface<'_>, place: ShellRect, horizon: i32, top: Rgb, low: Rgb) {
    const BAND: i32 = 3;
    let deep = paint::mix(top, [3, 3, 8], 0.5);
    let near = paint::mix(low, top, 0.45);
    let h = place.h;
    let mut y = 0;
    let mut shown: Option<(i32, Rgb)> = None;
    let flush = |surface: &mut Surface<'_>, from: i32, to: i32, color: Rgb| {
        let r = ShellRect {
            y: place.y + from,
            h: to - from,
            ..place
        };
        paint::fill_rect(surface, r, color);
    };
    while y < h {
        let color = if y < horizon {
            paint::mix(top, low, y as f32 / horizon as f32)
        } else {
            let t = (y - horizon) as f32 / (h - horizon).max(1) as f32;
            if t < 0.5 {
                paint::mix(near, deep, t * 2.0)
            } else {
                paint::mix(deep, [4, 4, 10], t * 2.0 - 1.0)
            }
        };
        // Bands of one color are one rectangle.
        match shown {
            Some((_, same)) if same == color => {}
            Some((from, before)) => {
                flush(surface, from, y, before);
                shown = Some((y, color));
            }
            None => shown = Some((y, color)),
        }
        // A band ends at the horizon.
        y = if y < horizon {
            (y + BAND).min(horizon)
        } else {
            y + BAND
        };
    }
    if let Some((from, color)) = shown {
        flush(surface, from, h, color);
    }
}

/// The same sky and sea as a picture in `r`, with fewer grains of a size
/// that can still be seen.
pub(super) fn draw_small(surface: &mut Surface<'_>, r: ShellRect, hour: f32, air: Air) {
    let [top, low, light] = air.sky(hour);
    let (w, h) = (r.w as f32, r.h as f32);
    let horizon = libm::floorf(h * 0.6);
    let (left, up) = (r.x as f32, r.y as f32);
    grounds(surface, r, horizon as i32, top, low);
    let day = (6.0..18.0).contains(&hour);
    let t = if day {
        (hour - 6.0) / 12.0
    } else {
        (hour + 6.0) % 24.0 / 12.0
    };
    let orb_r = (h * 0.075).max(4.0);
    let orb = (
        w * (0.55 + 0.38 * t),
        horizon - orb_r * 0.4 - libm::sinf(core::f32::consts::PI * t) * horizon * 0.62,
    );
    let pitch = 3.6f32;
    let mut row = 0;
    let mut y = pitch * 0.6;
    while y < horizon - 1.0 {
        let deep = libm::powf(y / horizon, 5.0);
        let mut col = 0;
        let mut x = (row % 2) as f32 * pitch / 2.0;
        while x < w {
            let (dx, dy) = (x - orb.0, y - orb.1);
            let far = libm::sqrtf(dx * dx + dy * dy);
            let near = libm::expf(-far / (orb_r * 2.4));
            let along = deep * libm::expf(-libm::fabsf(dx) / (w * 0.33));
            let mut v = near * 0.8 + along * 0.6;
            let chance = dots::hash(col, row + 31);
            if !day && chance > 0.985 {
                v = v.max(0.55 * chance);
            }
            let (more, tone) = air.veil(x / w * 1280.0, 1.0 - y / horizon, hour);
            let all = v + more * (1.0 - v.min(1.0) * 0.6);
            let strength = dots::clamp01(0.25 + all) * seen(all, 0.04, 0.15);
            if far >= orb_r + 1.2 && strength >= FAINTEST {
                dots::grain(
                    surface,
                    left + x,
                    up + y,
                    pitch * (0.1 + 0.3 * all.min(1.0)),
                    paint::mix(
                        paint::mix(low, light, 0.25 + v),
                        tone,
                        more / (more + v).max(0.01),
                    ),
                    strength,
                );
            }
            x += pitch;
            col += 1;
        }
        y += pitch * ROW;
        row += 1;
    }
    // The sun, or a crescent of the moon, in one piece at this size.
    surface.inside(
        ShellRect {
            h: horizon as i32 - 1,
            ..r
        },
        |s| {
            let (cx, cy) = (left + orb.0, up + orb.1);
            paint::fill_circle(s, cx, cy, orb_r, paint::mix(light, WHITE, 0.5), 255);
            if !day {
                let behind = paint::mix(top, low, dots::clamp01(orb.1 / horizon));
                paint::fill_circle(
                    s,
                    cx + orb_r * 0.42,
                    cy - orb_r * 0.24,
                    orb_r * 0.88,
                    behind,
                    255,
                );
            }
        },
    );
    let tone = paint::mix(top, low, 0.75);
    let rows = ((h - horizon) / 4.2) as i32;
    for row in 0..rows {
        let near = row as f32 / rows as f32;
        let y = horizon + 2.0 + (h - horizon) * libm::powf(near, 1.35);
        let pitch = 3.2 + 2.6 * near;
        let path = w * (0.03 + 0.13 * near);
        let mut col = 0;
        let mut x = (row % 2) as f32 * pitch / 2.0;
        while x < w {
            let wave = libm::sinf(x * 0.11 / (0.35 + near) + row as f32 * 0.7)
                + libm::sinf(x * 0.043 / (0.3 + near) + row as f32 * 1.9);
            let across = (x - orb.0) / path;
            let glint = libm::expf(-across * across)
                * if dots::hash(col, row + 977) > 0.34 {
                    1.0
                } else {
                    0.25
                };
            let v = 0.16 + 0.1 * wave + glint * (0.6 + 0.25 * wave);
            let strength = dots::clamp01(0.25 + v * 0.8) * seen(v, 0.0, 0.1);
            if strength >= FAINTEST {
                dots::grain(
                    surface,
                    left + x,
                    up + y + wave * 0.35,
                    pitch * (0.09 + 0.25 * v.min(1.0)),
                    paint::mix(tone, light, 0.24 + glint * 0.76),
                    strength,
                );
            }
            x += pitch;
            col += 1;
        }
    }
}

/// The time in the figures of the home, `h` high, at (`x`, `y`).
pub(super) fn small_time(
    surface: &mut Surface<'_>,
    at: (f32, f32),
    h: f32,
    text: &str,
    (hour, air): (f32, Air),
) {
    let [_, _, light] = air.sky(hour);
    figures(
        surface,
        at,
        h,
        (h * 0.055).max(1.0),
        text,
        paint::mix(light, WHITE, 0.4),
    );
}

// ---- the time -----------------------------------------------------------------

/// The figures as strokes in a cell 60 wide and 100 high, with the corners
/// cut like a gem's. Each stroke is a run of points.
const FIGURES: [&[&[(f32, f32)]]; 10] = [
    &[&[
        (22.0, 9.0),
        (38.0, 9.0),
        (51.0, 22.0),
        (51.0, 78.0),
        (38.0, 91.0),
        (22.0, 91.0),
        (9.0, 78.0),
        (9.0, 22.0),
        (22.0, 9.0),
    ]],
    &[&[(18.0, 24.0), (34.0, 9.0), (34.0, 91.0)]],
    &[&[
        (9.0, 23.0),
        (22.0, 9.0),
        (39.0, 9.0),
        (51.0, 21.0),
        (51.0, 37.0),
        (9.0, 79.0),
        (9.0, 91.0),
        (52.0, 91.0),
    ]],
    &[
        &[
            (9.0, 9.0),
            (39.0, 9.0),
            (51.0, 21.0),
            (51.0, 37.0),
            (40.0, 48.0),
            (24.0, 48.0),
        ],
        &[
            (40.0, 48.0),
            (51.0, 59.0),
            (51.0, 78.0),
            (38.0, 91.0),
            (21.0, 91.0),
            (8.0, 79.0),
        ],
    ],
    &[
        &[(36.0, 9.0), (9.0, 66.0), (54.0, 66.0)],
        &[(41.0, 42.0), (41.0, 91.0)],
    ],
    &[&[
        (50.0, 9.0),
        (12.0, 9.0),
        (12.0, 44.0),
        (38.0, 44.0),
        (51.0, 57.0),
        (51.0, 78.0),
        (38.0, 91.0),
        (21.0, 91.0),
        (8.0, 79.0),
    ]],
    &[&[
        (47.0, 9.0),
        (24.0, 9.0),
        (9.0, 24.0),
        (9.0, 78.0),
        (22.0, 91.0),
        (38.0, 91.0),
        (51.0, 78.0),
        (51.0, 58.0),
        (39.0, 46.0),
        (9.0, 46.0),
    ]],
    &[&[(8.0, 9.0), (52.0, 9.0), (52.0, 18.0), (25.0, 91.0)]],
    &[&[
        (22.0, 48.0),
        (10.0, 37.0),
        (10.0, 21.0),
        (22.0, 9.0),
        (38.0, 9.0),
        (50.0, 21.0),
        (50.0, 37.0),
        (38.0, 48.0),
        (22.0, 48.0),
        (9.0, 60.0),
        (9.0, 78.0),
        (22.0, 91.0),
        (38.0, 91.0),
        (51.0, 78.0),
        (51.0, 60.0),
        (38.0, 48.0),
    ]],
    &[&[
        (13.0, 91.0),
        (36.0, 91.0),
        (51.0, 76.0),
        (51.0, 22.0),
        (38.0, 9.0),
        (22.0, 9.0),
        (9.0, 22.0),
        (9.0, 42.0),
        (21.0, 54.0),
        (51.0, 54.0),
    ]],
];
const COLON: &[&[(f32, f32)]] = &[&[(12.0, 32.0), (12.0, 33.0)], &[(12.0, 68.0), (12.0, 69.0)]];
const FIGURE_W: f32 = 60.0;
const FIGURE_GAP: f32 = 12.0;
const COLON_W: f32 = 24.0;
/// Half the width of a figure's stroke.
const STROKE: f32 = 8.6;
/// The height of the figures on the 720 the home was drawn at.
const FIGURE_H: f32 = 118.0;
/// The left edge everything beside the figures keeps to.
const LEFT: f32 = 84.0;

fn strokes(ch: char) -> (&'static [&'static [(f32, f32)]], f32) {
    match ch.to_digit(10) {
        Some(d) => (FIGURES[d as usize], FIGURE_W),
        None => (COLON, COLON_W),
    }
}

/// How far a point is from a run of strokes, squared.
fn from_strokes(lines: &[&[(f32, f32)]], x: f32, y: f32) -> f32 {
    let mut best = f32::MAX;
    for pair in lines.iter().flat_map(|line| line.windows(2)) {
        let ((ax, ay), (bx, by)) = (pair[0], pair[1]);
        let (vx, vy) = (bx - ax, by - ay);
        let t = dots::clamp01(((x - ax) * vx + (y - ay) * vy) / (vx * vx + vy * vy).max(1e-6));
        let (dx, dy) = (x - ax - vx * t, y - ay - vy * t);
        best = best.min(dx * dx + dy * dy);
    }
    best
}

/// Where the time stands, with room for its light.
fn figures_place(s: &Scene) -> ShellRect {
    ShellRect {
        x: (s.left - 14.0 * s.k) as i32,
        y: (56.0 * s.k) as i32 + TOP_H / 4,
        w: (400.0 * s.k) as i32,
        h: (232.0 * s.k) as i32,
    }
}

/// The left edge the time stands on, and how far down the date under it
/// reaches: what stands below covers neither, nor the light in the sky.
pub(super) fn under_time(layout: &ShellLayoutV1) -> (i32, i32) {
    let s = scene(layout, 0.0);
    let date = layout.theme.text(date_px(&s), [0; 3]).px;
    let top = date_top(&s, figures_place(&s).y as f32 + 12.0 * s.k);
    (s.left as i32, top + i32::from(date))
}

/// The size of the date's letters, and where they begin under a time whose
/// upper edge is `top`.
fn date_px(s: &Scene) -> u16 {
    libm::roundf((19.0 * s.k).clamp(15.0, 30.0)) as u16
}

fn date_top(s: &Scene, top: f32) -> i32 {
    (top + (FIGURE_H + 16.0) * s.k) as i32
}

/// The value layer of the home: the time, the date and the field.
pub(super) fn values_rect(layout: &ShellLayoutV1) -> ShellRect {
    figures_place(&scene(layout, 0.0))
}

/// The field that says that typing finds things. Pressed, it opens the
/// palette.
pub(super) fn field_rect(layout: &ShellLayoutV1) -> ShellRect {
    let s = scene(layout, 0.0);
    let place = figures_place(&s);
    // The field holds letters of the shell's own size: it does not grow
    // with the drawing.
    let h = 40;
    ShellRect {
        x: s.left as i32,
        y: place.bottom() - h - 6,
        w: ((330.0 * s.k) as i32).clamp(250, 380),
        h,
    }
}

/// What the value layer shows of a snapshot.
pub(super) fn state(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
) -> (u64, Touch, Option<&'static str>) {
    let minute = match snap.wall_clock_s {
        0 => 0,
        at => format::local_seconds(at, layout.utc_offset_min) / 60,
    };
    (minute, snap.ui.touch(FIELD), None)
}

/// The press the field stands for.
pub(super) const FIELD: ShellHitV1 = ShellHitV1::Tool(ShellToolV1::Palette);

const WEEKDAYS: [&str; 7] = [
    "木曜日",
    "金曜日",
    "土曜日",
    "日曜日",
    "月曜日",
    "火曜日",
    "水曜日",
];

/// "12月30日 水曜日" of a local time; the first of 1970 was a Thursday.
pub(super) fn date_line(local_s: u64) -> format::ShellText {
    let days = local_s / 86_400;
    let (_, month, day) = format::civil(days);
    format::text(format_args!(
        "{month}月{day}日 {}",
        WEEKDAYS[(days % 7) as usize]
    ))
}

pub(super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    desk: ShellDeskV1,
    snap: &ShellSnapshotV1,
) {
    let th = surface.th;
    let hour = desk.hour();
    let [_, _, light] = Air::of(layout).sky(hour);
    let s = scene(layout, hour);
    let place = figures_place(&s);
    let left = s.left;
    let top = place.y as f32 + 12.0 * s.k;
    if snap.wall_clock_s != 0 {
        let local = format::local_seconds(snap.wall_clock_s, layout.utc_offset_min);
        figures(
            surface,
            (left, top),
            FIGURE_H * s.k,
            4.2 * s.k,
            format::clock_hm(local).as_str(),
            paint::mix(light, WHITE, 0.4),
        );
        let _ = paint::text(
            surface,
            left as i32 + 2,
            date_top(&s, top),
            th.text(date_px(&s), paint::mix(light, WHITE, 0.72)),
            date_line(local).as_str(),
            place.w,
        );
    }
    let field = field_rect(layout);
    let touch = snap.ui.touch(FIELD);
    glass(surface, field, field.h / 2, touch);
    let cy = field.y + field.h / 2;
    let ink = if touch == Touch::Rest {
        th.ink_soft
    } else {
        th.ink
    };
    widgets::icon(surface, Icon::Search, field.x + 22, cy, ink);
    let _ = paint::text(
        surface,
        field.x + 40,
        th.text_top(cy, 13),
        th.text(13, ink),
        "打てば、そのまま探せます",
        field.w - 52,
    );
}

/// A dark pane on the sky: what is behind it shows a little, and the light
/// lies on its upper edge.
pub(super) fn glass(surface: &mut Surface<'_>, r: ShellRect, radius: i32, touch: Touch) {
    paint::fill_round_rect(surface, r, radius, [0x15, 0x15, 0x1B], 168);
    let lift = match touch {
        Touch::Rest => 0,
        Touch::Hover => 16,
        Touch::Pressed => 8,
    };
    if lift > 0 {
        paint::fill_round_rect(surface, r, radius, WHITE, lift);
    }
    paint::stroke_round_rect(surface, r, radius, WHITE, 26);
    // The light on the edge goes out towards both ends.
    const STEPS: i32 = 8;
    let (left, long) = (r.x + radius, r.w - radius * 2);
    let step = (long / 4 / STEPS).max(1);
    let mut light = |x: i32, w: i32, alpha: i32| {
        let line = ShellRect {
            x,
            y: r.y + 1,
            w,
            h: 1,
        };
        paint::blend_rect(surface, line, WHITE, alpha as u8);
    };
    for at in 0..STEPS {
        let alpha = 26 * (at + 1) / (STEPS + 1);
        light(left + at * step, step, alpha);
        light(left + long - (at + 1) * step, step, alpha);
    }
    light(left + STEPS * step, long - STEPS * step * 2, 26);
}

/// `text` in grains, `h` high from its top left `at`: brighter towards the
/// top, as if lit from there, and soft at the edges of the strokes.
fn figures(surface: &mut Surface<'_>, at: (f32, f32), h: f32, pitch: f32, text: &str, color: Rgb) {
    let unit = h / 100.0;
    let mut left = at.0;
    for ch in text.chars() {
        let (lines, cell) = strokes(ch);
        let mut row = 0;
        let mut y = pitch / 2.0;
        while y < h {
            let mut x = (row % 2) as f32 * pitch / 2.0;
            while x < cell * unit {
                let far = libm::sqrtf(from_strokes(lines, x / unit, y / unit));
                // A grain at the edge is smaller, not gone.
                let full = dots::clamp01((STROKE - far) * unit / pitch + 0.55);
                if full > 0.05 {
                    dots::grain(
                        surface,
                        left + x,
                        at.1 + y,
                        pitch * (0.16 + 0.27 * full),
                        paint::mix(color, WHITE, 0.55 + 0.45 * (1.0 - y / h)),
                        0.35 + 0.65 * full,
                    );
                }
                x += pitch;
            }
            y += pitch * ROW;
            row += 1;
        }
        left += (cell + FIGURE_GAP) * unit;
    }
}
