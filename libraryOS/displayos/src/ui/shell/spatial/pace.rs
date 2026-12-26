//! Guest diagnostics. Distinguish accepted presents from the matching GPU
//! flushes. Neither is the monitor's physical scanout rate. Count each
//! camera sample once, then keep the last tour per world after returning.
use super::{Navigation, World};

const RECENT: usize = 512;

/// A flight is already paced by the compositor. A feed sample advances
/// the same camera; an ambient tick is needed only in between samples.
pub(crate) fn ambient_due(
    flying: bool,
    elapsed_ms: u64,
    sample_due: bool,
    input_busy: bool,
) -> bool {
    if flying {
        !sample_due || input_busy
    } else {
        elapsed_ms >= 16
    }
}

#[derive(Clone, Copy)]
struct Tour {
    started: u64,
    sample_ms: u64,
    first: u64,
    last: u64,
    hz: u64,
    frames: u32,
    ink: u32,
    intervals_us: [u32; RECENT],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub frames: u32,
    pub ink: u32,
    pub elapsed_ms: u64,
    pub fps_x10: u64,
    pub p95_us: u32,
    pub samples: usize,
}

impl Tour {
    const EMPTY: Self = Self {
        started: 0,
        sample_ms: 0,
        first: 0,
        last: 0,
        hz: 0,
        frames: 0,
        ink: 0,
        intervals_us: [0; RECENT],
    };

    fn present(&mut self, nav: &Navigation, sample_ms: u64, now: u64, hz: u64, ink: bool) {
        if !nav.touring
            || sample_ms == 0
            || sample_ms < nav.since
            || hz == 0
            || nav.world == World::Daybreak && nav.phase(sample_ms) >= nav.world.lap()
        {
            return;
        }
        if self.frames == 0 || self.started != nav.since || self.hz != hz {
            self.started = nav.since;
            self.hz = hz;
            self.first = now;
            self.frames = 0;
            self.ink = 0;
        } else {
            if sample_ms <= self.sample_ms || now <= self.last {
                return;
            }
            let us = u128::from(now - self.last) * 1_000_000 / u128::from(hz);
            self.intervals_us[(self.frames as usize - 1) % RECENT] =
                u32::try_from(us).unwrap_or(u32::MAX);
        }
        self.frames = self.frames.saturating_add(1);
        self.ink = self.ink.saturating_add(u32::from(ink));
        self.sample_ms = sample_ms;
        self.last = now;
    }

    fn summary(&self) -> Option<Summary> {
        if self.frames < 2 {
            return None;
        }
        let elapsed = u128::from(self.last - self.first);
        let hz = u128::from(self.hz);
        let intervals = self.frames - 1;
        let mut recent = self.intervals_us;
        let n = (intervals as usize).min(RECENT);
        let (_, p95, _) = recent[..n].select_nth_unstable((n * 95).div_ceil(100) - 1);
        Some(Summary {
            frames: self.frames,
            ink: self.ink,
            elapsed_ms: (elapsed * 1000 / hz) as u64,
            fps_x10: ((u128::from(intervals) * hz * 10 + elapsed / 2) / elapsed) as u64,
            p95_us: *p95,
            samples: n,
        })
    }
}

static TOURS: spin::Mutex<[Tour; 5]> = spin::Mutex::new([Tour::EMPTY; 5]);
static FLUSHES: spin::Mutex<[Tour; 5]> = spin::Mutex::new([Tour::EMPTY; 5]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sample {
    pub navigation: Navigation,
    pub at_ms: u64,
    pub ink: bool,
}

type FrameId = (u64, u64);

// The renderer admits a single flight. The next draw polls its predecessor
// before submitting any new work. Never associate a receipt by time alone.
#[derive(Default)]
struct Cameras {
    pending: Option<(FrameId, Sample)>,
    last_submission: Option<FrameId>,
    visible: Option<Sample>,
}

impl Cameras {
    fn submit(&mut self, gpu: bool, frame: Option<FrameId>, camera: Option<Sample>) -> bool {
        if gpu && camera.is_some() {
            // Missing or coalesced submissions do not present a new camera.
            if frame.is_none() || frame == self.last_submission {
                return false;
            }
            self.pending = frame.zip(camera);
            self.last_submission = frame;
        } else {
            self.pending = None;
            self.last_submission = None;
            self.visible = camera;
        }
        true
    }

    fn complete(&mut self, id: FrameId) -> Option<Sample> {
        let (expected, sample) = self.pending?;
        if expected != id {
            return None;
        }
        self.pending = None;
        self.visible = Some(sample);
        Some(sample)
    }
}

static CAMERAS: spin::Mutex<Cameras> = spin::Mutex::new(Cameras {
    pending: None,
    last_submission: None,
    visible: None,
});

pub(crate) fn presented(camera: Option<Sample>, gpu: bool, id: Option<FrameId>, now: u64, hz: u64) {
    if !CAMERAS.lock().submit(gpu, id, camera) {
        return;
    }
    if let Some(s) = camera.filter(|s| s.navigation.touring) {
        TOURS.lock()[s.navigation.world as usize].present(&s.navigation, s.at_ms, now, hz, s.ink);
    }
}

pub(crate) fn completed(id: FrameId, fence: u64, now: u64, hz: u64) {
    if fence == 0 || now == 0 || hz == 0 {
        return;
    }
    let Some(s) = CAMERAS.lock().complete(id) else {
        return;
    };
    if s.navigation.touring {
        FLUSHES.lock()[s.navigation.world as usize].present(&s.navigation, s.at_ms, now, hz, s.ink);
    }
}

pub(crate) fn visible() -> Option<Sample> {
    CAMERAS.lock().visible
}

pub(crate) fn last(world: World) -> Option<Summary> {
    TOURS.lock()[world as usize].summary()
}

pub(crate) fn last_flush(world: World) -> Option<Summary> {
    let i = world as usize;
    let since = TOURS.lock()[i].started;
    let tours = FLUSHES.lock();
    let last = &tours[i];
    if last.started != since {
        return None;
    }
    last.summary()
}

// Software-only timings. A CPU fallback may issue a frame without a
// present, so these are costs per draw and never count towards the rate.
static SOFTWARE: spin::Mutex<[[u64; 3]; 5]> = spin::Mutex::new([[0; 3]; 5]);

pub(super) fn painted(world: World, start: u64, projected: u64, end: u64) {
    if start >= projected || projected >= end {
        return;
    }
    let mut totals = SOFTWARE.lock();
    let row = &mut totals[world as usize];
    for (dst, n) in row.iter_mut().zip([1, projected - start, end - projected]) {
        *dst = dst.saturating_add(n);
    }
}

pub(crate) fn software_cost(world: World, hz: u64) -> Option<[u64; 3]> {
    let [frames, sky, projection] = SOFTWARE.lock()[world as usize];
    if hz == 0 || frames == 0 {
        return None;
    }
    let avg =
        |ticks: u64| (u128::from(ticks) * 1_000_000 / u128::from(hz) / u128::from(frames)) as u64;
    Some([frames, avg(sky), avg(projection)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_camera_draw_even_if_the_input_lull_would_end_during_a_frame() {
        for elapsed in [0, 1, 15, 16, 91, 200] {
            for idle_ms in [0, 299, 301, 700] {
                for due in [false, true] {
                    let busy = idle_ms < 300;
                    let ambient = ambient_due(true, elapsed, due, busy);
                    let feed = due && !busy;
                    assert_eq!(u8::from(ambient) + u8::from(feed), 1);
                    assert_eq!(ambient_due(false, elapsed, due, busy), elapsed >= 16);
                }
            }
        }
    }

    #[test]
    fn the_landing_hold_is_not_a_new_camera_or_a_frame_rate_sample() {
        let nav = Navigation {
            world: World::Daybreak,
            touring: true,
            since: 149,
            phase_ms: 21000,
            ..Navigation::REST
        };
        let mut tour = Tour::EMPTY;
        for i in [149, 168, 1148, 1149, 1150, 5150] {
            tour.present(&nav, i, i * 1000, 1_000_000, true);
        }
        let summary = tour.summary().unwrap();
        assert_eq!(summary.frames, 3);
        assert_eq!(summary.elapsed_ms, 999);
    }

    #[test]
    fn software_cost_ignores_invalid_intervals_and_counts_draws_only() {
        let w = World::Ink;
        painted(w, 400, 20, 60);
        assert_eq!(software_cost(w, 1), None);
        painted(w, 10, 20, 60);
        painted(w, 80, 110, 190);
        assert_eq!(software_cost(w, 0), None);
        assert_eq!(software_cost(w, 2_000_000), Some([2, 10, 30]));
    }

    #[test]
    fn only_the_matching_generation_and_ordinal_publish_the_camera_for_picking() {
        let mut frames = Cameras::default();
        let a = Sample {
            navigation: Navigation::REST,
            at_ms: 91,
            ink: false,
        };
        let b = Sample {
            at_ms: 108,
            ink: true,
            ..a
        };
        assert!(frames.submit(false, None, Some(a)));
        assert!(!frames.submit(true, None, Some(b)));
        assert_eq!(frames.visible, Some(a));
        assert!(frames.submit(true, Some((7, 22)), Some(b)));
        assert!(!frames.submit(true, Some((7, 22)), Some(a)));
        assert!(!frames.submit(true, None, Some(a)));
        assert_eq!(frames.complete((6, 22)), None);
        assert_eq!(frames.complete((7, 21)), None);
        assert_eq!(frames.visible, Some(a));
        assert_eq!(frames.complete((7, 22)), Some(b));
        assert_eq!(frames.complete((7, 22)), None);
        assert_eq!(frames.visible, Some(b));
        assert!(!frames.submit(true, Some((7, 22)), Some(a)));
        assert!(frames.submit(true, Some((7, 23)), Some(a)));
        assert!(frames.submit(false, None, None));
        assert_eq!(frames.complete((7, 23)), None);
        assert_eq!(frames.visible, None);
    }

    #[test]
    fn measures_elapsed_intervals_once_per_touring_camera_and_keeps_only_the_latest_tour() {
        let mut tour = Tour::EMPTY;
        let mut nav = Navigation {
            since: 200,
            ..Navigation::REST
        };
        tour.present(&nav, 200, 900, 1000, true);
        nav.touring = true;
        tour.present(&nav, 199, 901, 1000, true);
        tour.present(&nav, 200, 1000, 1000, true);
        tour.present(&nav, 200, 1012, 1000, true);
        tour.present(&nav, 220, 999, 1000, true);
        assert_eq!(tour.summary(), None);
        tour.present(&nav, 220, 1020, 1000, true);
        tour.present(&nav, 245, 1045, 1000, false);
        assert_eq!(
            tour.summary(),
            Some(Summary {
                frames: 3,
                ink: 2,
                elapsed_ms: 45,
                fps_x10: 444,
                p95_us: 25000,
                samples: 2
            })
        );
        nav.since = 300;
        tour.present(&nav, 300, 1500, 1000, true);
        assert_eq!(tour.summary(), None);
        for i in 1..=600 {
            tour.present(&nav, 300 + i * 16, 1500 + i * 16, 1000, true);
        }
        let result = tour.summary().unwrap();
        assert_eq!(result.samples, RECENT);
        assert_eq!(
            (result.frames, result.fps_x10, result.p95_us),
            (601, 625, 16000)
        );
    }
}
