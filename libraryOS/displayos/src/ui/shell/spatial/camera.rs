//! Y up, looking along -Z. The opening eye comes from the same camera as
//! the full-resolution city. Clipping takes place before division by depth.
use super::super::ShellRect;
use super::{
    Navigation, World,
    mesh::{Mesh, V3},
};

#[path = "daybreak.rs"]
mod daybreak;
pub(super) const NEAR: f32 = 0.2;
const TURN_MS: u64 = 420;
const ORBIT_MS: u32 = 48_000;

pub(super) fn mix(a: V3, b: V3, t: f32) -> V3 {
    core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn forward(yaw: f32, pitch: f32) -> V3 {
    let (sy, cy) = libm::sincosf(yaw);
    let (sx, cx) = libm::sincosf(pitch);
    [cx * sy, -sx, -cx * cy]
}

// A snapshot must be Eq and Copy. Retain the bits of a sampled camera,
// never a mesh, a device handle or an allocation in the input state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Flight {
    start: [u32; 8],
    // Paper attitude only. Carry the bank through interrupted turns without
    // feeding it back into the camera, picking, or the recorded film.
    guide_start: u32,
    guide_turn: u32,
    // A suspended approach is an exact pose, with no running clock.
    at_ms: Option<u64>,
    duration: u64,
}

impl Navigation {
    fn period(&self) -> u32 {
        if self.selected.is_some() {
            ORBIT_MS
        } else {
            self.world.lap()
        }
    }

    // Snap to the 60 Hz grid before advancing. Repeated single-frame
    // moves in either direction must never accumulate rounding error.
    pub(crate) fn seek(&mut self, now: u64, frames: i16) {
        let total = (self.period() * 60 / 1000) as i32;
        let current = (self.phase(now) * 60 + 500) / 1000;
        let target = current as i32 + i32::from(frames);
        let frame = if self.world == World::Daybreak {
            target.clamp(0, total)
        } else {
            target.rem_euclid(total)
        } as u32;
        self.phase_ms = (frame * 1000 + 30) / 60;
        self.touring = false;
        self.since = 0;
        self.flight = None;
        self.keyed = true;
    }
    pub(super) fn seconds(&self, now: u64) -> f32 {
        let ms = if self.keyed {
            self.phase(now)
        } else {
            (now % 120000) as u32
        };
        ms as f32 * 0.001
    }
    pub(super) fn phase(&self, now: u64) -> u32 {
        let period = self.period();
        if self.world == World::Daybreak {
            let elapsed = if self.touring {
                now.saturating_sub(self.since).min(u64::from(period)) as u32
            } else {
                0
            };
            return (self.phase_ms + elapsed).min(period);
        }
        let elapsed = if self.touring {
            (now.saturating_sub(self.since) % u64::from(period)) as u32
        } else {
            0
        };
        (self.phase_ms + elapsed) % period
    }
    fn shot(&self, now: u64) -> Option<super::tour::Sample> {
        (self.selected.is_none() && (self.touring || self.keyed || self.phase_ms != 0))
            .then(|| self.world.shot(self.phase(now)))
    }
    fn guide_bank(&self, now: u64) -> f32 {
        let target = self
            .shot(now)
            .filter(|_| self.world != World::Ink)
            .map_or(0., |key| key.value(8));
        let Some(f) = self.flight else {
            return target;
        };
        let start = f32::from_bits(f.guide_start);
        let Some(at) = f.at_ms else {
            return start;
        };
        let elapsed = now.saturating_sub(at);
        if now == 0 || elapsed >= f.duration {
            return target;
        }
        let t = elapsed as f32 / f.duration as f32;
        let arch = 4. * t * (1. - t);
        let level = start + (target - start) * t * t * (3. - 2. * t);
        (level + f32::from_bits(f.guide_turn) * arch * arch).clamp(-1., 1.)
    }
    pub(super) fn paused(mut self, now: u64) -> Self {
        if self.flight.is_some_and(|f| f.at_ms.is_some()) {
            self.flight = self.world.mesh().and_then(|mesh| {
                let f = self.flight?;
                let at = f.at_ms?;
                (now.saturating_sub(at) < f.duration).then(|| Flight {
                    duration: f.duration,
                    start: self.pose(&mesh, now).map(f32::to_bits),
                    guide_start: self.guide_bank(now).to_bits(),
                    guide_turn: 0,
                    at_ms: None,
                })
            });
        }
        self.phase_ms = self.phase(now);
        self.touring = false;
        self
    }
    pub(super) fn begin(&mut self, old: &Self, now: u64, animate: bool) {
        self.history.begin(old.history, now, animate);
        if self.world == World::Daybreak {
            self.flight = None;
            if self.touring {
                if !old.touring || old.world != self.world || self.since == 0 {
                    self.since = now;
                    if self.phase_ms >= self.period() {
                        self.phase_ms = 0;
                    }
                }
                if !animate {
                    self.phase_ms = self.phase(now);
                    self.touring = false;
                }
            } else if old.world == self.world
                && old.touring
                && self.since == old.since
                && self.since != 0
            {
                self.phase_ms = old.phase(now);
                if self.phase_ms == self.period() && animate && self.orbit == old.orbit {
                    self.phase_ms = 0;
                    self.since = now;
                    self.touring = true;
                }
            }
            return;
        }
        // Changing the viewport must not restart, pause or straighten an active turn.
        if (Self {
            cinema: self.cinema,
            history: self.history,
            orbits: self.orbits,
            route: self.route,
            ..*old
        }) == *self
            && self.page_id() == old.page_id()
        {
            return;
        }
        if self.keyed
            && !self.touring
            && (!old.keyed || self.phase_ms != old.phase_ms || (old.touring && self.since == 0))
        {
            // A frame step is an exact pose, even with reduced motion.
            return;
        }
        if old.touring && !self.touring && self.since == old.since {
            self.phase_ms = old.phase(now);
        }
        self.flight = None;
        if self.touring && !old.touring {
            self.since = now;
        }
        if animate
            && old.world == self.world
            && let Some(mesh) = self.world.mesh()
        {
            let start = old.pose(&mesh, now);
            let end = self.pose(&mesh, now);
            let turn = end[3] - start[3];
            let turn = turn - core::f32::consts::TAU * libm::roundf(turn / core::f32::consts::TAU);
            let mut duration = TURN_MS;
            if self.world == World::Internet && self.selected != old.selected {
                let dx = end[0] - start[0];
                let dz = end[2] - start[2];
                let length = libm::sqrtf(dx * dx + dz * dz) + (end[6] - start[6]).abs() * 0.45;
                duration = (850 + (length * 14.) as u64).min(2100);
            }
            self.flight = Some(Flight {
                duration,
                start: start.map(f32::to_bits),
                guide_start: old.guide_bank(now).to_bits(),
                guide_turn: (1.35 * turn).clamp(-0.74, 0.74).to_bits(),
                at_ms: Some(now),
            });
        }
    }
    pub fn moving(self, now: u64) -> bool {
        now != 0
            && ((self.touring
                && (self.world != World::Daybreak || self.phase(now) < self.period()))
                || self.history.phase(now) < 1.
                || self.flight.is_some_and(|f| {
                    f.at_ms
                        .is_some_and(|at| now.saturating_sub(at) < f.duration)
                }))
    }
    fn pose(&self, mesh: &Mesh<'_>, now: u64) -> [f32; 8] {
        if let Some(Flight {
            start, at_ms: None, ..
        }) = self.flight
        {
            return start.map(f32::from_bits);
        }
        let [x, y, z, yaw, pitch, roll, half, distance] = self
            .shot(now)
            .map_or(mesh.opening, |p| core::array::from_fn(|i| p.value(i)));
        let dir = forward(yaw, pitch);
        let site = self.selected.and_then(|id| mesh.site(usize::from(id)));
        let [mut cx, cy, cz] = site.unwrap_or([
            x + distance * dir[0],
            y + distance * dir[1],
            z + distance * dir[2],
        ]);
        // Four distinct page berths along the near rim of every station.
        if let Some(page) = self.page_id() {
            cx += (f32::from(page % super::internet::PER_PORT) - 1.5) * 1.18;
        }
        let radius = match (self.world, self.selected) {
            (_, None) => distance,
            (World::Ink, _) => 22.,
            (World::Internet, _) => 19.,
            (_, Some(0)) => 27.,
            _ => 13.,
        };
        let [orbit, tilt, zoom, lift] = self.orbit;
        let mut az = yaw + f32::from(orbit) * 0.11;
        let mut el = if site.is_some() { 0.21 } else { pitch };
        if site.is_some() && (self.touring || self.keyed || self.phase_ms != 0) {
            // A selected district keeps its own local orbit.
            let t = self.phase(now) as f32 * (core::f32::consts::TAU / ORBIT_MS as f32);
            az += t;
            el += 0.10 * libm::sinf(2. * t);
        }
        let mut end = [
            cx,
            cy + radius * f32::from(lift) * 0.035,
            cz,
            az,
            (el + f32::from(tilt) * 0.07).clamp(-1.46, 1.46),
            if site.is_some() { 0. } else { roll },
            radius * libm::expf(-0.12 * f32::from(zoom)),
            half,
        ];
        if now > 0
            && let Some(Flight {
                start,
                at_ms: Some(at),
                duration,
                ..
            }) = self.flight
        {
            let t = (now.saturating_sub(at) as f32 / duration as f32).min(1.);
            if t < 1. {
                let start = start.map(f32::from_bits);
                let k = t * t * (3. - 2. * t);
                // On reversing, start where the last frame stood, following
                // the short arc across the wraparound of a full turn.
                let delta = end[3] - start[3];
                end[3] -= core::f32::consts::TAU * libm::roundf(delta / core::f32::consts::TAU);
                // A large move feels like a cut when the whole scale
                // change is spent near one end. Interpolate magnification
                // geometrically, keeping the path of the pivot unchanged.
                let factor = end[6] / start[6];
                let travel = if !(0.5..=2.).contains(&factor) {
                    (libm::powf(factor, k) - 1.) / (factor - 1.)
                } else {
                    k
                };
                let dx = end[0] - start[0];
                end = core::array::from_fn(|i| {
                    start[i] + (end[i] - start[i]) * if i <= 2 || i == 6 { travel } else { k }
                });
                if duration > TURN_MS {
                    // Clear intervening rooftops and the network core. Both lift and
                    // bank have zero velocity at takeoff and landing, including when
                    // a second destination interrupts this approach.
                    let arch = 4. * travel * (1. - travel);
                    end[1] += arch * (duration as f32 * 0.011);
                    end[4] += arch * 0.21;
                    end[5] += arch * (1. - 2. * travel) * (dx * 0.009).clamp(-0.35, 0.35);
                }
            }
        }
        end
    }
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub eye: V3,
    pub shot: Option<super::tour::Sample>,
    archive: Option<super::tour::Sample>,
    pub docking: f32,
    pub guide_bank: f32,
    pub guide_period: f32,
    right: V3,
    up: V3,
    forward: V3,
    origin: [f32; 2],
    pub focal: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorldView {
    pub layer: u8,
    pub area: [u32; 4],
    pub camera: [u32; 36],
}

impl Camera {
    /// Match local()/screen() in the packed world's fixed-point coordinates.
    /// The GPU viewport handles the screen origin and Y inversion. Near is
    /// mapped to -w with an infinite far plane, before perspective division.
    pub fn world_view(&self, world: World, r: ShellRect, time: f32) -> WorldView {
        if let Some(row) = self.archive {
            return self.archive_view(row, r, time);
        }
        let mut eye = self.eye;
        let ink = world == World::Ink;
        if ink {
            eye[2] += 88.;
        }
        let mut camera = [0; 36];
        for (i, axis) in [self.right, self.up, self.forward].into_iter().enumerate() {
            let row = [
                axis[0] / 128.,
                axis[1] / 128.,
                axis[2] / 128.,
                -dot(axis, eye),
            ];
            camera[i * 4..i * 4 + 4].copy_from_slice(&row.map(f32::to_bits));
        }
        let dx = 2. / r.w as f32;
        let dy = 2. / r.h as f32;
        camera[12..16].copy_from_slice(
            &[self.focal * dx, self.focal * dy, -2. * NEAR, self.focal].map(f32::to_bits),
        );
        camera[16..20]
            .copy_from_slice(&[time, if ink { 1. } else { 0. }, dx, dy].map(f32::to_bits));
        camera[20..].copy_from_slice(&super::guide::pose(r, world, self, time).map(f32::to_bits));
        WorldView {
            layer: world as u8,
            area: [r.x, r.y, r.w, r.h].map(|x| x as u32),
            camera,
        }
    }
    pub fn new(area: ShellRect, mesh: &Mesh<'_>, nav: &Navigation, now: u64) -> Self {
        if nav.world == World::Daybreak {
            return Self::recorded(area, nav, nav.phase(now));
        }
        let [x, y, z, yaw, mut pitch, mut roll, mut distance, half] = nav.pose(mesh, now);
        let remaining = f32::from(nav.approach) / 1000.;
        distance += remaining * (distance * 0.46).min(18.);
        pitch += remaining * 0.11;
        roll -= remaining * 0.07;
        let direction = forward(yaw, pitch);
        let (sy, cy) = libm::sincosf(yaw);
        let (sx, cx) = libm::sincosf(pitch);
        let (sr, cr) = libm::sincosf(roll);
        let h = [cy, 0., sy];
        let v = [sx * sy, cx, -sx * cy];
        let right = core::array::from_fn(|i| h[i] * cr + v[i] * sr);
        let up = core::array::from_fn(|i| v[i] * cr - h[i] * sr);
        let eye = core::array::from_fn(|i| [x, y, z][i] - direction[i] * distance);
        let (w, h) = (area.w as f32, area.h as f32);
        Self {
            eye,
            right,
            up,
            forward: direction,
            origin: [area.x as f32 + w * 0.5, area.y as f32 + h * 0.5],
            shot: nav.shot(now),
            archive: None,
            guide_bank: nav.guide_bank(now),
            // Fit four cycles into a keyed 22 s Nexus lap. The other laps,
            // the local orbit and the free-running clock divide evenly by 6.
            guide_period: if nav.keyed && nav.selected.is_none() && nav.world == World::Nexus {
                5.5
            } else {
                6.
            },
            // Slide the guide down and aside as the station grows in view.
            docking: if nav.world == World::Internet && nav.shot(now).is_none() {
                ((41. - distance) / 22.).clamp(0., 1.)
            } else {
                0.
            },
            focal: (w * if nav.world == World::Ink { 0.94 } else { 1.55 }).min(h / (2. * half)),
        }
    }
    pub fn local(&self, p: V3) -> V3 {
        let d = [p[0] - self.eye[0], p[1] - self.eye[1], p[2] - self.eye[2]];
        [dot(self.right, d), -dot(self.up, d), dot(self.forward, d)]
    }
    pub fn screen(&self, [x, y, d]: V3) -> [f32; 2] {
        let k = self.focal / d;
        [self.origin[0] + x * k, self.origin[1] + y * k]
    }
    pub fn project(&self, p: V3) -> Option<[f32; 2]> {
        let q = self.local(p);
        (q[2] >= NEAR).then(|| self.screen(q))
    }
}
