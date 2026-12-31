//! A window comes out of its sign in the dock, and goes back into it when it
//! is put away. This is how it looks at each moment between: a size, a place
//! and a strength, for the compositor to draw it with as one piece. Grains
//! of light run with it, between the sign and the window's edge.

use super::alloc::vec::Vec;
use super::app_dock::{ShellDockBlockV1, ShellDockKeyV1};
use super::dots;
use super::draw_list::{self, Brush};
use super::layout::ShellRect;
use super::paint::{self, Rgb};

const OUT_MS: u64 = 460;
const BACK_MS: u64 = 430;
/// Without a sign in view.
const PLAIN_OUT_MS: u64 = 220;
const PLAIN_BACK_MS: u64 = 180;
/// How much smaller it is then where it starts and ends.
const PLAIN_LESS: f32 = 0.06;

/// Where a window is, for who looks at the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellStandsV1 {
    Out,
    /// Put away, by the person.
    Away,
    /// Out of view for a page, until the page is left.
    Aside,
}

/// What became of a window between two looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWentV1 {
    Came,
    Left,
    PutAway,
    Returned,
}

/// What a window did that stood `before` and stands `now`; `None` for one
/// that was not there, or is no more. Stepping aside for a page, and coming
/// back from that, is neither coming nor going.
pub const fn shell_went(
    before: Option<ShellStandsV1>,
    now: Option<ShellStandsV1>,
) -> Option<ShellWentV1> {
    use ShellStandsV1::{Away, Out};
    match (before, now) {
        (None, Some(Out)) => Some(ShellWentV1::Came),
        (Some(Out), None) => Some(ShellWentV1::Left),
        (Some(Out), Some(Away)) => Some(ShellWentV1::PutAway),
        (Some(Away), Some(Out)) => Some(ShellWentV1::Returned),
        _ => None,
    }
}

/// The way of a window: out of its sign, or back into it. Rectangles are in
/// the display's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellRiseV1 {
    pub back: bool,
    /// The block of its sign; `None` when none is in view: it only grows a
    /// little into its place, or shrinks a little and fades.
    pub sign: Option<ShellRect>,
    /// The dock lies along the bottom, not at a side.
    pub flat: bool,
    pub started_ms: u64,
}

/// How a window is drawn on its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellPoseV1 {
    /// Its size, of its own: across and down, about its middle.
    pub scale: (f32, f32),
    /// How far that middle is from where the window stands.
    pub shift: (f32, f32),
    /// How opaque it is.
    pub strength: f32,
}

fn ease(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let u = 2.0 - 2.0 * t;
        1.0 - u * u * u / 2.0
    }
}

/// When `ease` is `v`.
fn eased_at(v: f32) -> f32 {
    if v < 0.5 {
        libm::cbrtf(v / 4.0)
    } else {
        1.0 - libm::cbrtf(2.0 * (1.0 - v)) / 2.0
    }
}

fn middle(r: ShellRect) -> (f32, f32) {
    (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0)
}

impl ShellRiseV1 {
    pub const fn duration_ms(&self) -> u64 {
        match (self.sign.is_some(), self.back) {
            (true, false) => OUT_MS,
            (true, true) => BACK_MS,
            (false, false) => PLAIN_OUT_MS,
            (false, true) => PLAIN_BACK_MS,
        }
    }

    pub const fn done(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) >= self.duration_ms()
    }

    /// How near the window is to its sign: 0 in its place, 1 in the sign.
    fn near(&self, now_ms: u64) -> f32 {
        let passed = now_ms.saturating_sub(self.started_ms);
        let q = dots::clamp01(passed as f32 / self.duration_ms() as f32);
        if self.back {
            ease(q)
        } else {
            let left = 1.0 - q;
            left * left * left
        }
    }

    /// The other way from where the window is now: put away while it still
    /// comes, or called back while it goes.
    pub fn turned(&self, now_ms: u64) -> Self {
        let near = self.near(now_ms);
        let mut other = Self {
            back: !self.back,
            ..*self
        };
        let passed = if other.back {
            eased_at(near)
        } else {
            1.0 - libm::cbrtf(near)
        };
        let passed = libm::roundf(passed * other.duration_ms() as f32) as u64;
        other.started_ms = now_ms.saturating_sub(passed);
        other
    }

    /// Its sign stands at `block` now, `dt_ms` after the last time: the way
    /// bends there softly, so that a sign that leaps, or makes room, does
    /// not throw the window about.
    pub fn follow(&mut self, block: ShellRect, dt_ms: u64) {
        let Some(sign) = &mut self.sign else {
            return;
        };
        let share = 1.0 - libm::expf(-(dt_ms as f32) / 50.0);
        for (own, to) in [
            (&mut sign.x, block.x),
            (&mut sign.y, block.y),
            (&mut sign.w, block.w),
            (&mut sign.h, block.h),
        ] {
            let left = to - *own;
            *own += if left.abs() <= 2 {
                left
            } else {
                libm::roundf(left as f32 * share) as i32
            };
        }
    }

    /// How the window that stands at `window` is drawn at `now_ms`.
    pub fn pose(&self, window: ShellRect, now_ms: u64) -> ShellPoseV1 {
        let v = self.near(now_ms);
        let Some(sign) = self.sign else {
            let size = 1.0 - PLAIN_LESS * v;
            return ShellPoseV1 {
                scale: (size, size),
                shift: (0.0, 0.0),
                strength: 1.0 - v,
            };
        };
        // Along the dock it draws in at once, towards the dock only at the
        // end: so it pours into its sign, and out of it.
        let (along, towards) = (dots::clamp01(v * 1.15), v * v);
        let share =
            |sign: i32, window: i32, t: f32| dots::lerp(1.0, sign as f32 / window.max(1) as f32, t);
        let ((sx, sy), (wx, wy)) = (middle(sign), middle(window));
        let (scale, shift) = if self.flat {
            (
                (
                    share(sign.w, window.w, along),
                    share(sign.h, window.h, towards),
                ),
                ((sx - wx) * v, (sy - wy) * towards),
            )
        } else {
            (
                (
                    share(sign.w, window.w, towards),
                    share(sign.h, window.h, along),
                ),
                ((sx - wx) * towards, (sy - wy) * v),
            )
        };
        ShellPoseV1 {
            scale,
            shift,
            // It goes out over the last stretch before the sign.
            strength: dots::clamp01((1.0 - v) / 0.28),
        }
    }
}

impl ShellPoseV1 {
    /// The window that stands at `window` as it is drawn: its left and top
    /// edge, its width and its height.
    pub fn of(&self, window: ShellRect) -> [f32; 4] {
        let (cx, cy) = middle(window);
        let (w, h) = (
            window.w as f32 * self.scale.0,
            window.h as f32 * self.scale.1,
        );
        [
            cx + self.shift.0 - w / 2.0,
            cy + self.shift.1 - h / 2.0,
            w,
            h,
        ]
    }
}

// ---- the grains -------------------------------------------------------------------------

/// How far aside the grains swing, in units: half of it to each side.
const ARC: f32 = 80.0;
const ARC_BACK: f32 = 30.0;

/// The grains that run with a window between its sign and its edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellTrailV1 {
    pub back: bool,
    pub window: ShellRect,
    pub sign: ShellRect,
    pub tone: Rgb,
    /// The display's pixels to a unit.
    pub scale: f32,
    pub started_ms: u64,
}

impl ShellTrailV1 {
    pub const GRAINS: usize = 190;

    pub const fn duration_ms(&self) -> u64 {
        if self.back { 560 } else { 760 }
    }

    pub const fn done(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) >= self.duration_ms()
    }

    /// The place `along` (0 to 1) of the window's edge, from its top left
    /// around it.
    fn edge(&self, along: f32) -> (f32, f32) {
        let r = self.window;
        let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        let e = along * 2.0 * (w + h);
        if e < w {
            (x + e, y)
        } else if e < w + h {
            (x + w, y + e - w)
        } else if e < 2.0 * w + h {
            (x + w - (e - w - h), y + h)
        } else {
            (x, y + h - (e - 2.0 * w - h))
        }
    }

    /// Where grain `j` is, how large and how strong. `None` while it is not
    /// to be seen.
    fn grain(&self, j: i32, now_ms: u64) -> Option<(f32, f32, f32, f32)> {
        // One that has not started waits: it does not lie in the sign.
        let passed = now_ms.checked_sub(self.started_ms)?;
        let e = passed as f32 / self.duration_ms() as f32;
        let k = ease(dots::clamp01(e * 1.5 - dots::hash(j, 3) * 0.5));
        let strength = 1.0 - dots::clamp01((e - 0.7) / 0.3);
        if strength * 255.0 < 1.0 {
            return None;
        }
        let edge = self.edge(j as f32 / Self::GRAINS as f32);
        let sign = (
            self.sign.x as f32 + dots::hash(j, 1) * self.sign.w as f32,
            self.sign.y as f32 + dots::hash(j, 2) * self.sign.h as f32 * 0.6,
        );
        let swing = libm::sinf(k * core::f32::consts::PI) * (dots::hash(j, 7) - 0.5) * self.scale;
        // Going back they run into the sign as the window does: ahead of
        // it along the dock, and down only at the end.
        let (x, y) = if self.back {
            (
                dots::lerp(edge.0, sign.0, libm::powf(k, 0.8)) + swing * ARC_BACK,
                dots::lerp(edge.1, sign.1, k * k),
            )
        } else {
            (
                dots::lerp(sign.0, edge.0, k) + swing * ARC,
                dots::lerp(sign.1, edge.1, k),
            )
        };
        Some((x, y, (0.55 + dots::hash(j, 5)) * self.scale, strength))
    }

    /// Adds its grains at `now_ms` to `out`, each as a brush the way the
    /// device reads them. `from` is where the surface they are drawn on
    /// begins.
    pub fn draw(&self, now_ms: u64, from: (i32, i32), out: &mut Vec<u8>) {
        let ink = paint::mix(self.tone, [255; 3], 0.3).map(f32::from);
        for j in 0..Self::GRAINS as i32 {
            let Some((x, y, r, strength)) = self.grain(j, now_ms) else {
                continue;
            };
            let (x, y) = (x - from.0 as f32, y - from.1 as f32);
            let far = r + 1.0;
            let brush = Brush {
                bounds: [x - far, y - far, far * 2.0, far * 2.0],
                geometry: [x, y, r, 0.0],
                params: [f32::from(draw_list::CIRCLE), 0.0, 0.0, 0.0],
                color: [ink[0], ink[1], ink[2], strength * 255.0],
            };
            for part in [brush.bounds, brush.geometry, brush.params, brush.color] {
                for v in part {
                    out.extend_from_slice(&v.to_ne_bytes());
                }
            }
        }
    }
}

// ---- all windows on their way -----------------------------------------------------------

/// What is drawn of a window on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellRiseOfV1 {
    /// The window, which is in view.
    Shown,
    /// One that was put away: it is open, and out of view.
    Away,
    /// One that is closed: what the last frame showed of it.
    Closed,
}

/// What a window did, for it to go on its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellRiseStartV1 {
    pub window: u16,
    pub went: ShellWentV1,
    pub place: ShellRect,
    /// It had the keyboard.
    pub front: bool,
    /// What it belongs to on the dock, and the block it goes by there.
    pub program: Option<ShellDockKeyV1>,
    pub block: Option<ShellDockBlockV1>,
    /// The display's pixels to a unit.
    pub scale: f32,
}

/// Where the block of a window on its way stands in this frame, and the
/// window itself, when it is in view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellRiseSeenV1 {
    pub window: u16,
    pub block: Option<ShellDockBlockV1>,
    pub place: Option<ShellRect>,
}

/// A window on its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellRisingV1 {
    pub window: u16,
    pub of: ShellRiseOfV1,
    pub way: ShellRiseV1,
    pub program: Option<ShellDockKeyV1>,
    pub front: bool,
    /// It goes by its own block, not by its program's: it keeps to that,
    /// also when that is gone.
    small: bool,
    clock: Clock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Running {
    window: u16,
    trail: ShellTrailV1,
    clock: Clock,
}

/// When something began, for as long as that may still be put off. The first
/// frame brings the window's picture, which can take a while: the way goes
/// on from where that frame showed it, instead of having passed meanwhile.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Clock {
    begun_ms: u64,
    frames: u8,
}

impl Clock {
    const FRAME_MS: u64 = 17;

    const fn new(begun_ms: u64) -> Self {
        Self {
            begun_ms,
            frames: 0,
        }
    }

    /// Of what went on already.
    const fn running(begun_ms: u64) -> Self {
        Self {
            begun_ms,
            frames: 2,
        }
    }

    /// One frame on: by how much what began is put off.
    fn late(&mut self, now_ms: u64) -> u64 {
        let passed = now_ms.saturating_sub(self.begun_ms);
        let late = match self.frames {
            0 => passed,
            1 => passed.saturating_sub(Self::FRAME_MS),
            _ => return 0,
        };
        self.frames += 1;
        self.begun_ms += late;
        late
    }
}

/// The windows on their way, and the grains that run with them.
#[derive(Clone, Debug)]
pub struct ShellRisesV1 {
    now_ms: u64,
    ways: Vec<ShellRisingV1>,
    trails: Vec<Running>,
}

impl ShellRisesV1 {
    /// As many go their way at once. More than that come and go at once,
    /// as they do without any of this.
    const MOST: usize = 4;
    const MOST_TRAILS: usize = 6;
    /// The grains wait a moment for a window that goes back.
    const BACK_AFTER_MS: u64 = 90;

    pub const fn new() -> Self {
        Self {
            now_ms: 0,
            ways: Vec::new(),
            trails: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ways.is_empty() && self.trails.is_empty()
    }

    pub fn clear(&mut self) {
        self.ways.clear();
        self.trails.clear();
    }

    pub fn ways(&self) -> &[ShellRisingV1] {
        &self.ways
    }

    pub fn window(&self, id: u16) -> Option<&ShellRisingV1> {
        self.ways.iter().find(|own| own.window == id)
    }

    /// Sends a window on its way. One that is on it already turns where it
    /// is.
    pub fn begin(&mut self, start: ShellRiseStartV1, now_ms: u64) {
        let (of, back) = match start.went {
            ShellWentV1::Came | ShellWentV1::Returned => (ShellRiseOfV1::Shown, false),
            ShellWentV1::PutAway => (ShellRiseOfV1::Away, true),
            ShellWentV1::Left => (ShellRiseOfV1::Closed, true),
        };
        let old = self
            .ways
            .iter()
            .position(|own| own.window == start.window)
            .map(|at| self.ways.remove(at))
            // A window that comes under the number of a closed one is
            // another.
            .filter(|old| old.of != ShellRiseOfV1::Closed && old.way.back != back);
        if self.ways.len() >= Self::MOST {
            return;
        }
        let block = start.block;
        let own = match old {
            Some(old) => ShellRisingV1 {
                of,
                way: old.way.turned(now_ms),
                front: start.front,
                clock: Clock::running(now_ms),
                ..old
            },
            None => ShellRisingV1 {
                window: start.window,
                of,
                way: ShellRiseV1 {
                    back,
                    sign: block.map(|block| block.at),
                    flat: block.is_none_or(|block| block.flat),
                    started_ms: now_ms,
                },
                program: start.program,
                front: start.front,
                small: block.is_some_and(|block| block.small),
                clock: Clock::new(now_ms),
            },
        };
        if let (Some(sign), Some(block)) = (own.way.sign, block)
            && self.trails.len() < Self::MOST_TRAILS
        {
            self.trails.push(Running {
                window: start.window,
                trail: ShellTrailV1 {
                    back,
                    window: start.place,
                    sign,
                    tone: block.tone,
                    scale: start.scale,
                    started_ms: now_ms + if back { Self::BACK_AFTER_MS } else { 0 },
                },
                clock: Clock::new(now_ms),
            });
        }
        self.ways.push(own);
    }

    /// One frame on. True when that frame has something of this to draw, or
    /// to draw for the first time without.
    pub fn step(&mut self, now_ms: u64, seen: &[ShellRiseSeenV1]) -> bool {
        if self.is_empty() {
            return false;
        }
        let dt_ms = now_ms.saturating_sub(self.now_ms).min(100);
        self.now_ms = now_ms;
        let seen = |id: u16| seen.iter().find(|seen| seen.window == id);
        for own in &mut self.ways {
            own.way.started_ms += own.clock.late(now_ms);
            let block = seen(own.window).and_then(|seen| seen.block);
            if let Some(block) = block.filter(|block| block.small || !own.small) {
                own.small = block.small;
                own.way.follow(block.at, dt_ms);
            }
        }
        for run in &mut self.trails {
            let trail = &mut run.trail;
            trail.started_ms += run.clock.late(now_ms);
            let way = self.ways.iter().find(|own| own.window == run.window);
            if let Some(sign) = way
                .filter(|own| own.way.back == trail.back)
                .and_then(|own| own.way.sign)
            {
                trail.sign = sign;
            }
            // A window can be carried along before the grains are there.
            if let Some(place) = seen(run.window).and_then(|seen| seen.place) {
                trail.window = place;
            }
        }
        self.ways.retain(|own| !own.way.done(now_ms));
        self.trails.retain(|run| !run.trail.done(now_ms));
        true
    }

    /// How window `id`, which stands at `place`, is drawn in this frame;
    /// `None` when it just stands there.
    pub fn pose(&self, id: u16, place: ShellRect) -> Option<ShellPoseV1> {
        self.window(id).map(|own| own.way.pose(place, self.now_ms))
    }

    /// Adds the grains of this frame to `out` (`ShellTrailV1::draw`).
    pub fn draw(&self, from: (i32, i32), out: &mut Vec<u8>) {
        for run in &self.trails {
            run.trail.draw(self.now_ms, from, out);
        }
    }
}
