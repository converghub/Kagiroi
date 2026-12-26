//! Guest camera for the recorded Daybreak tour.
//! No pixels are sampled from a saved screen. Every vertex is transformed
//! from the same immutable sample at any viewport, including during a seek.
use super::super::{tour::Sample, vermillion};
use super::{Camera, Navigation, ShellRect, V3, World, WorldView, dot};

fn unit(x: V3) -> V3 {
    let k = 1. / libm::sqrtf(dot(x, x).max(1.0e-10));
    x.map(|a| a * k)
}
fn combine(a: V3, x: f32, b: V3, y: f32) -> V3 {
    core::array::from_fn(|i| x * a[i] + y * b[i])
}
impl Navigation {
    #[cfg(any(test, target_os = "none"))]
    pub(crate) fn matches_daybreak(&self, now: u64, projection: Option<(u8, [u32; 3])>) -> bool {
        if self.world != World::Daybreak {
            return false;
        }
        let row = World::Daybreak.shot(self.phase(now));
        projection
            == Some((
                World::Daybreak as u8,
                [self.seconds(now), row.value(21), row.value(22)].map(f32::to_bits),
            ))
    }
}

impl Camera {
    pub(super) fn recorded(area: ShellRect, nav: &Navigation, at: u32) -> Self {
        let row = World::Daybreak.shot(at);
        let axis = |i: usize| core::array::from_fn(|j| row.value(i + j));
        // The interpolated camera rows need to be orthonormal for
        // inverse rays and the physical size of the folded guide.
        let mut right = unit(axis(0));
        let mut up = unit(combine(axis(3), 1., right, -dot(right, axis(3))));
        let mut forward = unit(combine(
            combine(axis(6), 1., right, -dot(right, axis(6))),
            1.,
            up,
            -dot(up, axis(6)),
        ));
        let [turn, tilt, zoom, lift] = nav.orbit;
        let (s, c) = libm::sincosf(f32::from(turn) * 0.07);
        (right, forward) = (
            combine(right, c, forward, -s),
            combine(forward, c, right, s),
        );
        let (s, c) = libm::sincosf(f32::from(tilt) * 0.043);
        (up, forward) = (combine(up, c, forward, -s), combine(forward, c, up, s));
        let eye = combine(axis(9), 1., up, f32::from(lift) * 0.116);
        let (w, h) = (area.w as f32, area.h as f32);
        let focal = (w * 1.076).min(h * 1.104) * libm::expf(f32::from(zoom) * 0.045);
        Self {
            eye,
            right,
            up,
            forward,
            focal,
            origin: [area.x as f32 + w * row.value(19), area.y as f32 + h * 0.5],
            shot: None,
            archive: Some(row),
            docking: 0.,
            guide_bank: 0.,
            guide_period: 6.,
        }
    }

    pub(in super::super) fn archive_paper(&self, r: ShellRect, t: f32) -> Option<[f32; 14]> {
        let row = self.archive?;
        let (w, h) = (r.w as f32, r.h as f32);
        let lens = [row.value(19), 0.5, w / self.focal, h / self.focal];
        let mut guide = core::array::from_fn(|i| row.value(12 + i));
        // At the narrowest aspect keep the original span, at a very wide
        // aspect keep the guide within the height of the aperture.
        // Widening the field of view must not enlarge the folded geometry
        // until its wing intersects the near clip plane.
        let home = (w * 1.076).min(h * 1.104);
        guide[3] *= (h / w * (16. / 9.)).min(1.) * (self.focal / home).min(1.);
        Some(vermillion::pose(t, guide, lens))
    }

    pub(super) fn archive_view(&self, row: Sample, r: ShellRect, t: f32) -> WorldView {
        let mut v = [0.; 36];
        for (i, a) in [self.right, self.up, self.forward].into_iter().enumerate() {
            v[i * 4..i * 4 + 4].copy_from_slice(&[
                a[0] / 128.,
                a[1] / 128.,
                a[2] / 128.,
                -dot(a, self.eye),
            ]);
        }
        v[12..20].copy_from_slice(&[
            2. * self.focal / r.w as f32,
            2. * self.focal / r.h as f32,
            -0.16,
            self.focal,
            t,
            -1.,
            2. * row.value(19) - 1.,
            row.value(20),
        ]);
        v[20..34].copy_from_slice(&self.archive_paper(r, t).unwrap_or([0.; 14]));
        v[34] = row.value(21);
        v[35] = row.value(22);
        WorldView {
            layer: World::Daybreak as u8,
            area: [r.x, r.y, r.w, r.h].map(|x| x as u32),
            camera: v.map(f32::to_bits),
        }
    }

    /// The CPU stream retains its original index order. Only opaque KGS1
    /// faces in this layer use the high bit of the spare byte for an actor.
    pub(in super::super) fn visible_panel(&self, tag: u8) -> bool {
        self.archive.is_none_or(|row| {
            let side = usize::from(tag >> 7);
            let r = 1. - f32::from(tag & 127) / 128.;
            row.value(21 + side).abs() >= r
        })
    }
}

// Two retarded poses at u = 1/2 and 1. The current orbit is held fixed over
// the interval. Only the recording's eye and orientation vary, so a seek
// is independent of the mouse trajectory and of the previous displayed frame.
impl WorldView {
    pub(crate) fn wake(&self, nav: &Navigation, now: u64) -> [u32; 28] {
        let mut data = [0.; 28];
        if self.layer != World::Daybreak as u8 {
            return [0; 28];
        }
        let [x, y, w, h] = self.area.map(|p| p as i32);
        let rect = ShellRect { x, y, w, h };
        let at = nav.phase(now);
        // Use the same millisecond grid as Camera::recorded, with both
        // earlier samples inside the track even at the very first frame.
        let half = at.min(810) / 2;
        let present = Camera::recorded(rect, nav, at);
        let pose = self.camera.map(f32::from_bits);
        let counter = (pose[32] + pose[33]) * 0.5;
        data[24] = (half * 2) as f32 * 0.001;
        // Bound the displacement by a fraction of one local plume length.
        let row = [pose[20], pose[21], pose[22]];
        data[27] = (2.5 * libm::sqrtf(dot(row, row))).clamp(0.02, 0.85);
        for i in 0..2 {
            let delay = (i as u32 + 1) * half;
            let past = Camera::recorded(rect, nav, at - delay);
            let t = (pose[16] - delay as f32 * 0.001).max(0.);
            let p = past.archive_paper(rect, t).unwrap_or([0.; 14]);
            let rows = present.relative_pose(&past, &p, &pose[20..32]);
            data[12 * i..12 * (i + 1)].copy_from_slice(&rows);
            data[25 + i] = (p[12] + p[13]) * 0.5 - counter;
        }
        data.map(f32::to_bits)
    }
}

impl Camera {
    // Lift each old view-space axis to world space and project it through
    // today's eye. Translation acts on the point column only. Store the
    // difference to the current pose, so the head has exactly zero offset.
    fn relative_pose(&self, old: &Camera, old_pose: &[f32; 14], current: &[f32]) -> [f32; 12] {
        let mut rows = [0.; 12];
        let shift = combine(old.eye, 1., self.eye, -1.);
        for (i, axis) in [self.right, self.up, self.forward].into_iter().enumerate() {
            let r = [old.right, old.up, old.forward].map(|v| dot(axis, v));
            for j in 0..4 {
                let p = [old_pose[j], old_pose[j + 4], old_pose[j + 8]];
                let move_eye = if j == 3 { dot(shift, axis) } else { 0. };
                rows[i * 4 + j] = (dot(r, p) + move_eye) - current[i * 4 + j];
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wing_history_has_a_world_space_source_and_seeks_without_frame_state() {
        let r = ShellRect {
            x: 0,
            y: 0,
            w: 3840,
            h: 2160,
        };
        for orbit in [[0; 4], [-17, 8, 20, -28], [512, -20, -20, 28]] {
            for ms in [0, 1, 405, 809, 810, 940, 3601, 8304, 13195, 17000, 22000] {
                let nav = Navigation {
                    world: World::Daybreak,
                    keyed: true,
                    orbit,
                    phase_ms: ms,
                    ..Navigation::REST
                };
                let current = Camera::recorded(r, &nav, ms);
                let view = current.world_view(nav.world, r, ms as f32 * 0.001);
                let wake = view.wake(&nav, 0);
                assert_eq!(wake, view.wake(&nav, 7_000));
                let wake = wake.map(f32::from_bits);
                let camera = view.camera.map(f32::from_bits);
                assert!(wake.iter().all(|x| x.is_finite()));
                assert!((0.0..=0.811).contains(&wake[24]));
                assert!((0.02..=0.85).contains(&wake[27]));
                for i in 0..2 {
                    let age = (ms.min(810) / 2) * (i as u32 + 1);
                    let old = Camera::recorded(r, &nav, ms - age);
                    let pose = old.archive_paper(r, (ms - age) as f32 * 0.001).unwrap();
                    let counter = (camera[32] + camera[33]) * 0.5 + wake[25 + i];
                    assert!((counter - (pose[12] + pose[13]) * 0.5).abs() < 0.00001);
                    // Four affinely independent probe points. Lift each one
                    // through the past camera, then project into today's view.
                    for v in [[0.; 3], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]] {
                        let apply = |a: &[f32]| dot([a[0], a[1], a[2]], v) + a[3];
                        let mut p = old.eye;
                        for (j, axis) in [old.right, old.up, old.forward].into_iter().enumerate() {
                            p = combine(p, 1., axis, apply(&pose[4 * j..]));
                        }
                        let d = combine(p, 1., current.eye, -1.);
                        for (k, a) in [current.right, current.up, current.forward]
                            .into_iter()
                            .enumerate()
                        {
                            let q = apply(&camera[20 + k * 4..]) + apply(&wake[12 * i + k * 4..]);
                            assert!((dot(a, d) - q).abs() < 0.00005);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn all_cuts_and_hinges_in_the_archived_flight_are_bounded() {
        let nav = Navigation {
            world: World::Daybreak,
            keyed: true,
            ..Navigation::REST
        };
        for (w, h) in [(3840, 2160), (1280, 720), (390, 844), (844, 390)] {
            let r = ShellRect { x: 0, y: 0, w, h };
            let mut progress = 0.;
            for n in 0..=1320 {
                let at = (n * 1000 + 30) / 60;
                let c = Camera::recorded(r, &nav, at);
                let v = c.world_view(World::Daybreak, r, at as f32 * 0.001);
                assert_eq!(v.layer, 4);
                let p = v.camera.map(f32::from_bits);
                assert!(p.iter().all(|x| x.is_finite()));
                assert_eq!(p[17], -1.);
                assert!((-1.0..=1.).contains(&p[18]));
                assert!((0.0..=1.).contains(&p[19]));
                for x in [c.up, c.forward, c.right] {
                    assert!((dot(x, x) - 1.).abs() < 0.00001);
                }
                assert!(
                    dot(c.right, c.up).abs() < 0.00001
                        && dot(c.up, c.forward).abs() < 0.00001
                        && dot(c.right, c.forward).abs() < 0.00001
                );
                let args = [v.camera[16], v.camera[34], v.camera[35]];
                let view = Navigation {
                    phase_ms: at,
                    ..nav
                };
                assert!(view.matches_daybreak(0, Some((4, args))));
                assert!(!view.matches_daybreak(0, None));
                assert!(!view.matches_daybreak(0, Some((0, args))));
                for i in 0..3 {
                    let mut stale = args;
                    stale[i] ^= 1;
                    assert!(!view.matches_daybreak(0, Some((4, stale))));
                }
                let q = World::Daybreak.shot(at).value(23);
                assert!(q >= progress);
                progress = q;
                if n == 0 {
                    assert_eq!(&p[34..], &[-1., -1.]);
                }
                if n == 480 {
                    assert_eq!(&p[34..], &[0., 0.]);
                    assert!(!c.visible_panel(127) && !c.visible_panel(255));
                }
                if n == 744 {
                    assert!(p[34] > 0.95 && p[35] == 0.);
                }
                if n == 1320 {
                    assert_eq!(&p[34..], &[1., 1.]);
                }
            }
            assert_eq!(progress, 1.);
        }
    }
}

#[cfg(test)]
#[test]
fn archived_camera_pauses_on_its_own_clock_and_never_calls_a_live_target() {
    use super::super::{Action, ShellUiV1, ShellViewV1, settle};
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    let before = ui;
    let go = |ui: &mut ShellUiV1, a: Action, t: u64, m: bool| {
        let old = *ui;
        Navigation::apply(ui, a);
        settle(&old, ui, t, m);
    };
    go(&mut ui, Action::Scene(World::Daybreak), 120, true);
    assert_eq!(ui.spatial.phase(120), 0);
    assert_eq!(ui.spatial.phase(8211), 8091);
    go(&mut ui, Action::Cinema, 8211, true);
    go(&mut ui, Action::Tour, 11000, true);
    assert_eq!(ui.spatial.phase(23000), 10880);
    let paused = ui;
    go(&mut ui, Action::Focus(1), 23000, true);
    go(&mut ui, Action::Open(1), 23000, true);
    assert_eq!(ui, paused);
    ui.spatial.seek(23000, 60);
    assert_eq!(ui.spatial.phase(25000), 11883);
    go(&mut ui, Action::Tour, 26000, true);
    assert_eq!(ui.spatial.phase(38000), 22000);
    assert!(!ui.spatial.moving(38000));
    go(&mut ui, Action::Tour, 39000, true);
    assert_eq!(ui.spatial.phase(39010), 10);
    go(&mut ui, Action::Scene(World::Ink), 39200, true);
    assert_eq!(ui.spatial.world, World::Ink);
    let mut still = before;
    go(&mut still, Action::Scene(World::Daybreak), 300, false);
    assert_eq!(still.spatial.phase(59000), 0);
    assert!(!still.spatial.moving(59000));
    still.spatial.seek(59000, 60);
    assert_eq!(still.spatial.phase(59000), 1000);
    go(&mut still, Action::Back, 62000, true);
    assert_eq!(still.view, before.spatial.previous);
}
