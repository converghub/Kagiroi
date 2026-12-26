//! Motion from the same original timeline as the web renderer. The samples
//! contain eye, yaw, pitch, roll, half FOV tangent, orbit radius and bank.
//! The ink track carries flutter in place of bank and 16 extra pose values.
use super::World;

const STEP_MS: u32 = 50;
const NIGHT_FLOATS: usize = 9;
const DAY: &[u8; 441 * 24 * 4] = include_bytes!("../../../../assets/spatial/dawn-tour.f32le");
const INK_FLOATS: usize = 25;
const NEXUS: &[u8; 441 * 4 * NIGHT_FLOATS] =
    include_bytes!("../../../../assets/spatial/nexus-tour.f32le");
const CORRIDOR: &[u8; 181 * 4 * NIGHT_FLOATS] =
    include_bytes!("../../../../assets/spatial/corridor-tour.f32le");
const INTERNET: &[u8; 841 * 4 * NIGHT_FLOATS] =
    include_bytes!("../../../../assets/spatial/internet-tour.f32le");
const INK: &[u8; 1135 * 4 * INK_FLOATS] =
    include_bytes!("../../../../assets/spatial/ink-tour.f32le");

#[derive(Clone, Copy)]
pub(super) struct Sample {
    a: &'static [u8],
    b: &'static [u8],
    k: f32,
}

impl Sample {
    pub fn value(self, index: usize) -> f32 {
        let j = 4 * index;
        let read = |s: &[u8]| f32::from_le_bytes([s[j], s[j + 1], s[j + 2], s[j + 3]]);
        let first = read(self.a);
        let mut delta = read(self.b) - first;
        if index == 3 {
            // Take the short arc when the source crosses +/- pi.
            delta -= core::f32::consts::TAU * libm::roundf(delta / core::f32::consts::TAU);
        }
        first + delta * self.k
    }
}

impl World {
    fn track(self) -> (&'static [u8], usize) {
        match self {
            World::Daybreak => (DAY, 4 * 24),
            World::Nexus => (NEXUS, 4 * NIGHT_FLOATS),
            World::Corridor => (CORRIDOR, 4 * NIGHT_FLOATS),
            World::Internet => (INTERNET, 4 * NIGHT_FLOATS),
            World::Ink => (INK, 4 * INK_FLOATS),
        }
    }
    fn duration(self) -> u32 {
        let (data, stride) = self.track();
        (data.len() / stride - 1) as u32 * STEP_MS
    }
    pub(super) fn lap(self) -> u32 {
        self.duration()
            * if matches!(self, World::Nexus | World::Internet | World::Daybreak) {
                1
            } else {
                2
            }
    }
    pub(super) fn shot(self, elapsed: u32) -> Sample {
        let mut t = if self == World::Daybreak {
            elapsed.min(self.lap())
        } else {
            elapsed % self.lap()
        };
        let duration = self.duration();
        let mut at = t as f32;
        if !matches!(self, World::Nexus | World::Internet | World::Daybreak) {
            // Keep the open tracks running until T. Slow only at the
            // turnaround, then retrace the same path without teleporting.
            if t > duration {
                t = 2 * duration - t;
            }
            at = t as f32;
            let edge = t.min(duration - t);
            if edge < 500 {
                let p = edge as f32 / 500.;
                let q = edge as f32 * p * (2. - p);
                at = if t == edge { q } else { duration as f32 - q };
            }
        }
        let (data, stride) = self.track();
        let u = at / STEP_MS as f32;
        let j = (u as usize).min(data.len() / stride - 2);
        Sample {
            a: &data[j * stride..(j + 1) * stride],
            b: &data[(j + 1) * stride..(j + 2) * stride],
            k: u - j as f32,
        }
    }
}
