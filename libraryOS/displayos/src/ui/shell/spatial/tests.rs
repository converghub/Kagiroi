use super::super::{
    ShellDrawList, ShellRect, ShellThemeV1,
    paint::{self, Surface},
};
use super::*;
use camera::Camera;
use transition::Passage;

#[test]
fn packed_world_matches_the_cpu_lens_at_4k_including_the_ink_origin() {
    let area = rect(34, 51, 3542, 2050);
    for world in [World::Nexus, World::Corridor, World::Ink, World::Internet] {
        let mesh = world.mesh().unwrap();
        let mut nav = Navigation::REST;
        nav.world = world;
        for approach in [0, 750] {
            nav.approach = approach;
            let cam = Camera::new(area, &mesh, &nav, 2000);
            let view = cam.world_view(world, area, 2.);
            assert_eq!(view.area, [34, 51, 3542, 2050]);
            assert_eq!(view.layer, world as u8);
            let u = view.camera.map(f32::from_bits);
            assert_eq!(u[14], -2. * camera::NEAR);
            assert_eq!(u[16], 2.);
            assert_eq!(u[17], if world == World::Ink { 1. } else { 0. });
            for p in [mesh.site(0).unwrap(), mesh.site(1).unwrap()] {
                let [x, y, z] = p;
                let z = z + 88. * u[17];
                let row = |i: usize| 128. * (x * u[i] + y * u[i + 1] + z * u[i + 2]) + u[i + 3];
                let local = cam.local(p);
                assert!((row(8) - local[2]).abs() < 0.0001);
                if local[2] > camera::NEAR {
                    let screen = cam.screen(local);
                    let clip = [row(0) * u[12] / row(8), row(4) * u[13] / row(8)];
                    let x = area.x as f32 + (1. + clip[0]) * 0.5 * area.w as f32;
                    let y = area.y as f32 + (1. - clip[1]) * 0.5 * area.h as f32;
                    assert!((x - screen[0]).abs() < 0.02 && (y - screen[1]).abs() < 0.02);
                }
            }
        }
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> ShellRect {
    ShellRect { x, y, w, h }
}

#[test]
fn the_first_upload_does_not_consume_the_visible_transition() {
    let mut first = Passage::new(true, 10, None);
    first.resume(54);
    assert!(!first.step(54));
    first.resume(1954);
    assert!(!first.step(1954));
    assert_eq!(first.strength(), 0);
    assert!(!first.step(2194));
    assert_eq!(first.strength(), 128);
    let mut reverse = Passage::new(false, 2194, Some(first));
    reverse.resume(2220);
    assert!(!reverse.step(2220));
    assert_eq!(reverse.strength(), 128);
    assert!(reverse.step(2460));
    assert_eq!(reverse.strength(), 0);
    assert!(first.step(2434));
    assert_eq!(first.strength(), 256);
}

#[test]
fn reversible_passage_samples_the_last_painted_camera_and_preserves_both_endpoints() {
    let mut nav = Navigation::REST;
    let mut enter = Passage::new(true, 500, None);
    assert_eq!(enter.apply(&mut nav), 0);
    let mesh = World::Nexus.mesh().unwrap();
    let pose = |n: &Navigation| Camera::new(rect(0, 0, 1920, 1080), &mesh, n, 500).eye;
    let far = pose(&nav);
    assert!(!enter.step(740));
    assert_eq!(enter.apply(&mut nav), 128);
    let middle = pose(&nav);
    let mut leave = Passage::new(false, 1120, Some(enter));
    assert_eq!(leave.apply(&mut nav), 128);
    assert_eq!(middle, pose(&nav));
    assert!(leave.step(1360));
    assert_eq!(leave.apply(&mut nav), 0);
    assert_eq!(pose(&nav), far);
    assert!(enter.step(980));
    assert_eq!(enter.apply(&mut nav), 256);
    assert_ne!(pose(&nav), middle);
    for (q, want) in [(0, 0xff00ff01), (128, 0xff7f7f80), (256, 0xffff00ff)] {
        let mut pixel = [0xffff00ff];
        Passage::blend(&mut pixel, &[0xff00ff01], q);
        assert_eq!(pixel[0], want);
    }
}

#[test]
fn the_software_passage_blends_the_whole_window_stack_once_and_clips_both_origins() {
    let mut passage = Passage::new(true, 0, None);
    assert!(!passage.step(240));
    let mut city = vec![0xff001100_u32; 900];
    for (i, pixel) in city.iter_mut().enumerate() {
        *pixel |= ((i % 256) as u32) << 16;
    }
    let mut frame = vec![0xff112200_u32; 310 * 3];
    // A foreground window covers the background window, and is still
    // opaque at their intersection before the passage is applied.
    frame[113..275].fill(0xff0000ee);
    frame[205..260].fill(0xff000022);
    let original = frame.clone();
    let mut writes = 0;
    passage.over_desktop(
        &city,
        300,
        [-3, -1, 302, 5],
        [280, 2],
        |x, y, row| {
            let i = y as usize * 310 + x as usize;
            row.copy_from_slice(&original[i..i + row.len()]);
            true
        },
        |x, y, row| {
            let i = y as usize * 310 + x as usize;
            frame[i..i + row.len()].copy_from_slice(row);
            writes += 1;
        },
    );
    assert_eq!(writes, 4);
    for (i, &pixel) in frame.iter().enumerate() {
        let (x, y) = (i % 310, i / 310);
        if x < 280 && y < 2 {
            let src = city[(y + 1) * 300 + x + 3];
            let dst = original[i];
            for shift in [0, 8, 16] {
                assert_eq!(
                    (pixel >> shift) & 255,
                    (((src >> shift) & 255) + ((dst >> shift) & 255)) / 2
                );
            }
            assert_eq!(pixel >> 24, 255);
        } else {
            assert_eq!(pixel, original[i]);
        }
    }
    assert_eq!(frame[219] & 255, 17);
    passage.over_desktop(
        &city,
        300,
        [3, 3, 8, 1],
        [6, 8],
        |_, _, _| false,
        |_, _, _| panic!("missing backing"),
    );
    assert!(passage.step(480));
    passage.over_desktop(
        &city,
        300,
        [3, 3, 8, 1],
        [6, 8],
        |_, _, _| panic!("opaque"),
        |x, y, row| assert_eq!((x, y, row), (3, 3, &city[..3])),
    );
}

#[test]
fn passage_samples_the_real_desktop_only_in_the_last_native_instance() {
    let list = ShellDrawList::new(3840, 2160);
    let native = list.native_vertices().unwrap();
    for (strength, opacity) in [(0, 1.), (128, 0.5), (256, 0.)] {
        let bytes = list.passage_vertices(strength).unwrap();
        assert_eq!(&bytes[..native.len()], native);
        let quad: Vec<f32> = bytes[native.len()..]
            .chunks_exact(4)
            .map(|x| f32::from_ne_bytes(x.try_into().unwrap()))
            .collect();
        assert_eq!(quad.len(), 16);
        assert_eq!(quad[..4], [0., 0., 3840., 2160.]);
        assert_eq!(quad[8], 9.);
        assert_eq!(quad[15], opacity);
    }
    assert!(list.passage_vertices(257).is_none());
    assert!(
        ShellDrawList::with_density(1920, 1080, 2)
            .passage_vertices(128)
            .is_none()
    );
}

#[test]
fn opening_eye_and_all_46_stops_match_the_city_and_retarget_without_a_jump() {
    let area = rect(30, 50, 960, 540);
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    for world in [World::Nexus, World::Ink, World::Corridor] {
        Navigation::apply(&mut ui, Action::Scene(world));
        let mesh = world.mesh().unwrap();
        let initial = Camera::new(area, &mesh, &ui.spatial, 0);
        for (eye, expected) in initial.eye.into_iter().zip(mesh.opening) {
            assert!((eye - expected).abs() < 0.0001);
        }
        for id in 0..world.sites() {
            Navigation::apply(&mut ui, Action::Scene(world));
            Navigation::apply(&mut ui, Action::Focus(id as u8));
            let selected = ui.spatial.world.mesh().unwrap();
            let cam = Camera::new(area, &selected, &ui.spatial, 0);
            let [x, y] = cam.project(mesh.site(id).unwrap()).unwrap();
            assert!((x - 510.).abs() < 0.001 && (y - 320.).abs() < 0.001);
            let old = ui;
            Navigation::apply(&mut ui, Action::Turn(true));
            settle(&old, &mut ui, 40, true);
            assert!(ui.spatial.moving(200));
            let earlier = Camera::new(area, &selected, &ui.spatial, 200).eye;
            let old = ui;
            Navigation::apply(&mut ui, Action::Home);
            settle(&old, &mut ui, 200, true);
            assert_eq!(Camera::new(area, &selected, &ui.spatial, 200).eye, earlier);
            assert!(!ui.spatial.moving(700));
        }
    }
}

#[test]
fn a_disabled_clock_is_still_and_navigation_never_changes_a_hidden_view() {
    let mut ui = ShellUiV1::REST;
    Navigation::apply(&mut ui, Action::Scene(World::Ink));
    assert_eq!(ui, ShellUiV1::REST);
    let old = ShellUiV1 {
        view: ShellViewV1::Processes,
        ..ui
    };
    ui.view = ShellViewV1::City;
    settle(&old, &mut ui, 80, false);
    let before = ui;
    Navigation::apply(&mut ui, Action::Tour);
    settle(&before, &mut ui, 100, false);
    assert!(!ui.spatial.moving(120));
    Navigation::apply(&mut ui, Action::Focus(u8::MAX));
    assert_eq!(ui.spatial.selected, None);
    Navigation::apply(&mut ui, Action::Back);
    assert_eq!(ui.view, ShellViewV1::Processes);
}

#[test]
fn pausing_a_lap_and_turning_back_mid_flight_hold_the_exact_camera() {
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    let mesh = ui.spatial.world.mesh().unwrap();
    let eye =
        |ui: &ShellUiV1, now| Camera::new(rect(0, 0, 3840, 2160), &mesh, &ui.spatial, now).eye;
    let step = |ui: &mut ShellUiV1, action, now| {
        let old = *ui;
        Navigation::apply(ui, action);
        settle(&old, ui, now, true);
    };
    step(&mut ui, Action::Tour, 100);
    let quarter = eye(&ui, 12100);
    assert_ne!(quarter, eye(&ui, 100));
    step(&mut ui, Action::Tour, 12100);
    assert_eq!(eye(&ui, 13200), quarter);
    step(&mut ui, Action::Tour, 13200);
    let moving = eye(&ui, 14800);
    step(&mut ui, Action::Back, 14800);
    assert_eq!(eye(&ui, 16000), moving);
    let old = ui;
    ui.view = ShellViewV1::City;
    settle(&old, &mut ui, 17000, true);
    assert_eq!(eye(&ui, 17100), moving);
    step(&mut ui, Action::Focus(3), 17500);
    let mid = eye(&ui, 17680);
    assert_ne!(mid, moving);
    step(&mut ui, Action::Back, 17680);
    assert_eq!(eye(&ui, 20000), mid);
    assert!(!ui.spatial.moving(20000));
}

#[test]
fn single_frame_steps_hold_the_entire_scene_and_wrap_without_drift() {
    for world in [World::Nexus, World::Corridor, World::Ink, World::Internet] {
        let area = rect(0, 0, 3840, 2160);
        let mesh = world.mesh().unwrap();
        let mut nav = Navigation {
            world,
            ..Navigation::REST
        };
        let sample = |v: &Navigation, now| {
            Camera::new(area, &mesh, v, now).world_view(world, area, v.seconds(now))
        };
        let original = nav;
        nav.seek(1337, 1);
        nav.begin(&original, 1337, true);
        assert!(!nav.moving(2000));
        assert_eq!(nav.phase_ms, 17);
        let first = sample(&nav, 1500);
        assert_eq!(first, sample(&nav, 36200));
        for _ in 1..60 {
            nav.seek(5000, 1);
        }
        assert_eq!(nav.phase_ms, 1000);
        assert_ne!(first, sample(&nav, 6100));
        nav.seek(6300, -60);
        assert_eq!(nav.phase_ms, 0);
        nav.seek(6400, -1);
        assert_eq!(nav.phase_ms, world.lap() - 17);
        nav.seek(6600, 2);
        assert_eq!(first, sample(&nav, 7000));
        let before = nav;
        nav.touring = true;
        nav.begin(&before, 9000, true);
        assert_eq!(sample(&nav, 9000), first);
        assert!(nav.moving(9010));
        let running = nav;
        nav.seek(9983, 1);
        nav.begin(&running, 9983, true);
        assert_eq!(nav.phase_ms, 1017);
        assert!(!nav.moving(9999));
        assert_eq!(sample(&nav, 9999), sample(&nav, 19999));
        nav.focus(None);
        assert!(!nav.keyed);
    }
}

#[test]
fn all_tours_follow_the_source_eyes_and_pause_without_a_jump() {
    let r = rect(0, 0, 3840, 2160);
    for (world, expected) in [
        (
            World::Internet,
            [-7.962963104248047, 4.259259223937988, 37.074073791503906],
        ),
        (World::Nexus, [-43.3332, 31.9040, -109.0175]),
        (World::Corridor, [3.7959, 9.0932, -23.6199]),
        (World::Ink, [-1.5787, 7.7606, 3.7474]),
    ] {
        let mesh = world.mesh().unwrap();
        let nav = Navigation {
            world,
            touring: true,
            since: 100,
            ..Navigation::REST
        };
        let camera = |time| Camera::new(r, &mesh, &nav, 100 + time);
        let actual = camera(7000);
        for (eye, axis) in actual.eye.into_iter().zip(expected) {
            assert!((eye - axis).abs() < 0.001, "{world:?}: {:?}", actual.eye);
        }
        if world == World::Ink {
            let pose = actual.world_view(world, r, 7.).camera.map(f32::from_bits);
            // The uploaded hinge and camera-space translation come from
            // key 140 of Flight, including the change of depth convention.
            for (i, v) in [(23, 0.83384), (27, -0.86288), (31, 2.68960), (32, -0.09057)] {
                assert!((pose[i] - v).abs() < 0.00002, "{} {}", i, pose[i]);
            }
        }
        let paused = nav.paused(7100);
        assert_eq!(Camera::new(r, &mesh, &paused, 65123).eye, actual.eye);
        let mut again = paused;
        again.touring = true;
        again.begin(&paused, 65123, true);
        assert_eq!(Camera::new(r, &mesh, &again, 65123).eye, actual.eye);
        assert_eq!(Camera::new(r, &mesh, &again, 66123).eye, camera(8000).eye);
        let lap = u64::from(world.lap());
        assert_eq!(camera(0).eye, camera(lap).eye);
        if matches!(world, World::Corridor | World::Ink) {
            assert_eq!(camera(7000).eye, camera(lap - 7000).eye);
        }
        // Quantization does not change the orientation across the yaw
        // wrap. Test the time seam and every single key of the route.
        let mut last = camera(0);
        for ms in (25..=lap).step_by(25) {
            let next = camera(ms);
            assert!(next.eye.iter().all(|v| v.is_finite()));
            assert!(next.focal > 0. && next.focal.is_finite());
            let a = last.local(next.eye);
            let travel2 = a.iter().map(|v| v * v).sum::<f32>();
            assert!(travel2 < 1.0, "{world:?} at {ms}ms: {travel2}");
            last = next;
        }
    }
}

#[test]
fn malformed_mesh_is_rejected_before_any_face_can_be_drawn() {
    let raw = include_bytes!("../../../../assets/spatial/nexus.kg3");
    for size in [0, 4, 47, 48, raw.len() - 1] {
        assert!(mesh::Mesh::read(&raw[..size], 9).is_none());
    }
    for i in [0, 4, 8, 12, 16, 40, 48] {
        let mut bytes = raw.to_vec();
        bytes[i..i + 4].fill(255);
        assert!(mesh::Mesh::read(&bytes, 9).is_none());
    }
    let mut bytes = raw.to_vec();
    let at = bytes.len() - 12;
    bytes[at..at + 2].fill(255);
    let mesh = mesh::Mesh::read(&bytes, 9).unwrap();
    let mut pixels = [0; 32 * 32];
    let mut s = Surface::over(&mut pixels, 32, 32, ShellThemeV1::MIDNIGHT).unwrap();
    let area = rect(0, 0, 32, 32);
    let cam = Camera::new(area, &mesh, &Navigation::REST, 0);
    assert!(render::world(&mut s, area, &cam, mesh).is_none());
    // Nor is a kind that the painter does not know.
    for kind in [3, 3 | mesh::ON_LAST, 8, 255] {
        let mut bytes = raw.to_vec();
        bytes[at + 6] = kind;
        let mesh = mesh::Mesh::read(&bytes, 9).unwrap();
        assert!(render::world(&mut s, area, &cam, mesh).is_none());
    }
    assert_eq!(pixels, [0; 32 * 32]);
}

/// How many strokes of the letters around `sign` are in view, and in how many
/// of them the middle has the colour of a letter once the city is painted.
fn letters_seen(cam: &Camera, mesh: mesh::Mesh<'_>, area: ShellRect, sign: mesh::V3) -> (i32, i32) {
    const LETTER: [u8; 3] = [179, 246, 255];
    let (w, h) = (area.w as usize, area.h as usize);
    let mut pixels = vec![0xff000000u32; w * h];
    let mut s = Surface::over(&mut pixels, w, h, ShellThemeV1::MIDNIGHT).unwrap();
    render::world(&mut s, area, cam, mesh).unwrap();
    let points: Vec<_> = mesh.vertices().collect();
    let (mut seen, mut all) = (0, 0);
    for p in mesh.primitives.chunks_exact(12) {
        let [a, b] = [0, 2].map(|at| points[mesh::index(p, at)]);
        let middle: mesh::V3 = core::array::from_fn(|i| (a[i] + b[i]) * 0.5);
        if p[6] & !mesh::ON_LAST != 1
            || p[8..11] != LETTER
            || (0..3).any(|i| (middle[i] - sign[i]).abs() > 5.)
        {
            continue;
        }
        let [x, y] = cam.project(middle).unwrap();
        assert!(area.contains(x as i32, y as i32), "{x},{y}");
        all += 1;
        // A stroke may be a pixel wide, and its middle a mixture.
        let got = pixels[y as usize * w + x as usize].to_be_bytes();
        seen += i32::from((0..3).all(|i| got[i + 1] >= LETTER[i] / 3));
    }
    (seen, all)
}

// The painter sorts whole primitives. A board that is seen at an angle is
// nearer in its middle than the letters at its far end.
#[test]
fn the_sign_of_every_station_is_painted_with_all_its_letters() {
    let mesh = World::Internet.mesh().unwrap();
    let area = rect(0, 0, 1480, 1000);
    let mut start = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    Navigation::apply(&mut start, Action::Scene(World::Internet));
    for station in 0..8 {
        let mut near = start;
        Navigation::apply(&mut near, Action::Focus(station));
        settle(&start, &mut near, 20, false);
        let sign = mesh.site(usize::from(station)).unwrap();
        let sign = [sign[0], sign[1] - 1.3, sign[2] + 4.2];
        for (from, ui) in [("the opening", &start), ("the station", &near)] {
            let cam = Camera::new(area, &mesh, &ui.spatial, 5000);
            let (seen, all) = letters_seen(&cam, mesh, area, sign);
            // A route or a light may cross a letter.
            assert!(
                all >= 10 && seen >= all - 2,
                "station {station} from {from}: {seen} of {all}"
            );
        }
    }
}

#[test]
fn software_projection_resolves_four_samples_without_seams_or_filtering_the_desktop() {
    let area = rect(4, 3, 32, 64);
    let mut pixels = [0xff000000; 40 * 72];
    let draw = |s: &mut Surface<'_>| {
        s.inside(area, |s| {
            ShellDrawList::project(s, area, |s| {
                // Each pixel on the diagonal has one or three red samples.
                paint::triangle(s, [[4., 3.], [4., 67.], [36., 67.]], [255, 0, 0], 128);
                paint::triangle(s, [[4., 3.], [36., 3.], [36., 67.]], [0, 0, 255], 128);
                Some(())
            })
            .unwrap();
        });
        paint::fill_rect(s, rect(6, 4, 1, 1), [0, 255, 0]);
    };
    let theme = ShellThemeV1::MIDNIGHT;
    draw(&mut Surface::over(&mut pixels, 40, 72, theme).unwrap());
    for y in 0..72 {
        for x in 0..40 {
            let expected = if x == 6 && y == 4 {
                0xff00ff00
            } else if !area.contains(x, y) {
                0xff000000
            } else {
                let red = match (y - 3) - 2 * (x - 4) {
                    i32::MIN..=-1 => 0,
                    0 => 32,
                    1 => 96,
                    _ => 128,
                };
                0xff000000 | red << 16 | (128 - red)
            };
            assert_eq!(pixels[(40 * y + x) as usize], expected, "at {x},{y}");
        }
    }
    let mut list = ShellDrawList::new(40, 72);
    draw(&mut Surface {
        buf: &mut [],
        scene: Some(&mut list),
        w: 40,
        h: 72,
        th: theme,
        dots: None,
        map: None,
        clip: None,
    });
    let mut audit = [0xff000000; 40 * 72];
    assert!(list.render_ink_reference(&mut audit, theme));
    assert!(matches!(audit[40 * 3 + 4], 0xff800000 | 0xff000080));
    assert_ne!(audit[40 * 3 + 4], pixels[40 * 3 + 4]);
    let view = rect(5, 4, 27, 45);
    let mut sub = [0xff000000; 27 * 45];
    assert!(list.render_region(&mut sub, theme, view));
    for (i, px) in sub.iter().enumerate() {
        assert_eq!(*px, pixels[(4 + i / 27) * 40 + 5 + i % 27]);
    }
}

#[test]
fn adjacent_translucent_faces_cover_once_and_clip_on_dense_gpu_surfaces() {
    let mut pixels = [0xff000000; 32 * 24];
    let area = rect(6, 5, 18, 12);
    let draw = |s: &mut Surface<'_>| {
        s.inside(rect(3, 4, 24, 16), |s| {
            s.inside(area, |s| {
                let [a, b, c, d] = [[-4., -4.], [36., -4.], [36., 28.], [-4., 28.]];
                for points in [[a, b, c], [d, c, a]] {
                    paint::triangle(s, points, [255, 255, 255], 128);
                }
            })
        })
    };
    let mut s = Surface::over(&mut pixels, 32, 24, ShellThemeV1::MIDNIGHT).unwrap();
    draw(&mut s);
    assert_eq!(s.clip, None);
    for (i, &color) in pixels.iter().enumerate() {
        assert_eq!(
            color,
            if area.contains(i as i32 % 32, i as i32 / 32) {
                0xff808080
            } else {
                0xff000000
            }
        );
    }
    for d in 1..=3 {
        let mut list = ShellDrawList::with_density(32, 24, d);
        let mut s = Surface {
            buf: &mut [],
            scene: Some(&mut list),
            w: 32,
            h: 24,
            th: ShellThemeV1::MIDNIGHT,
            dots: None,
            map: None,
            clip: None,
        };
        draw(&mut s);
        assert!(!list.brushes.is_empty());
        for b in &list.brushes {
            assert_eq!(b.params[0], 8.);
            for [x, y] in [
                [b.geometry[0], b.geometry[1]],
                [b.geometry[2], b.geometry[3]],
                [b.params[1], b.params[2]],
            ] {
                assert!((6.0..=24.0).contains(&(x / d as f32)));
                assert!((5.0..=17.0).contains(&(y / d as f32)));
            }
        }
        if d == 1 {
            let mut replay = [0xff000000; 32 * 24];
            assert!(list.render_cpu(&mut replay, ShellThemeV1::MIDNIGHT));
            assert_eq!(pixels, replay);
        }
    }
}

#[test]
fn nested_clip_contains_both_projected_shapes_and_partial_glyphs() {
    let (w, h) = (192, 64);
    let full = rect(0, 0, 192, 64);
    let clip = rect(30, 8, 80, 18);
    let theme = ShellThemeV1::MIDNIGHT;
    for glyphs in [false, true] {
        let draw = |s: &mut Surface<'_>, inner: ShellRect| {
            if glyphs {
                s.inside(inner, |s| {
                    paint::text(
                        s,
                        5,
                        7,
                        theme.text(22, [255; 3]).semibold(),
                        "WWWWWWWW",
                        184,
                    );
                });
            } else {
                s.inside(full, |s| {
                    ShellDrawList::project(s, full, |s| {
                        s.inside(inner, |s| {
                            paint::fill_circle(s, 40., 12., 10., [95, 237, 60], 190);
                            paint::line(s, (2., 26.), (152., 11.), 3.5, [222, 112, 84], 169);
                        });
                        Some(())
                    })
                    .unwrap();
                });
            }
        };
        let bg = 0xff000000;
        let mut reference = vec![bg; w * h];
        let mut result = reference.clone();
        draw(
            &mut Surface::over(&mut reference, w, h, theme).unwrap(),
            full,
        );
        draw(&mut Surface::over(&mut result, w, h, theme).unwrap(), clip);
        assert!(result.iter().any(|&p| p != bg));
        assert_ne!(reference, result);
        for (i, pixel) in result.iter().enumerate() {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            assert_eq!(
                *pixel,
                if clip.contains(x, y) {
                    reference[i]
                } else {
                    bg
                },
                "at {x},{y} glyphs={glyphs}"
            );
        }
        let mut list = ShellDrawList::new(w, h);
        draw(
            &mut Surface {
                buf: &mut [],
                w,
                h,
                scene: Some(&mut list),
                th: theme,
                dots: None,
                clip: None,
                map: None,
            },
            clip,
        );
        let mut replay = vec![bg; w * h];
        assert!(list.render_cpu(&mut replay, theme));
        assert_eq!(result.iter().zip(replay).position(|(p, q)| *p != q), None);
    }
}

#[test]
fn sparse_resolution_matches_four_explicit_samples_for_overlapping_translucency() {
    const W: usize = 249;
    const H: usize = 99;
    let clip = rect(3, 5, 241, 93);
    let theme = ShellThemeV1::MIDNIGHT;
    let draw = |s: &mut Surface<'_>, scale: f32| {
        // More than two 64-bit words of ordered geometry. Keep gaps between
        // both edges and a thin column of overlapping primitives.
        for i in 0..150 {
            let x = [1.25, 118.75, 242.125][i % 3];
            let y = (i * 29 % 107) as f32 + 0.375;
            let a = (11 + i * 17 % 215) as u8;
            let c = [a, 27, 201];
            paint::fill_circle(s, x * scale, y * scale, 3.25 * scale, c, a);
            paint::line(
                s,
                ((x + 6.) * scale, (y - 13.) * scale),
                (x * scale, y * scale),
                1.25 * scale,
                [95, 131, a],
                180,
            );
        }
        paint::triangle(
            s,
            [[108., 11.], [127., 15.], [121., 87.]].map(|p| p.map(|v| v * scale)),
            [41, 233, 192],
            93,
        );
    };
    let mut result = vec![0xff112c65; W * H];
    let mut reference = vec![0xff112c65; 4 * W * H];
    Surface::over(&mut result, W, H, theme)
        .unwrap()
        .inside(clip, |s| {
            ShellDrawList::project(s, clip, |s| {
                draw(s, 1.);
                Some(())
            })
            .unwrap();
        });
    Surface::over(&mut reference, 2 * W, 2 * H, theme)
        .unwrap()
        .inside(rect(6, 10, 482, 186), |s| draw(s, 2.));
    for (i, px) in result.iter().enumerate() {
        let p = i / W * 4 * W + i % W * 2;
        for shift in [0, 8, 16, 24] {
            let sum: u32 = [0, 1, 2 * W, 2 * W + 1]
                .map(|d| (reference[p + d] >> shift) & 255)
                .iter()
                .sum();
            assert_eq!(
                (px >> shift) & 255,
                (sum + 2) / 4,
                "pixel {i} shift {shift}"
            );
        }
    }
}

#[test]
fn clipped_discs_preserve_distance_coverage_inside_their_strip() {
    let clip = rect(9, 7, 49, 31);
    for (cx, cy, r) in [
        (7.25, 6., 5.4),
        (41.5, 31.5, 0.35),
        (30., 25., 14.),
        (77., 3., 49.),
        (35., -940., 33.),
    ] {
        let mut buf = [0xff000000; 64 * 48];
        let mut s = Surface::over(&mut buf, 64, 48, ShellThemeV1::MIDNIGHT).unwrap();
        s.inside(clip, |s| paint::fill_circle(s, cx, cy, r, [255; 3], 191));
        for y in 0..48 {
            for x in 0..64 {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let cov = (r - libm::sqrtf(dx * dx + dy * dy) + 0.5).clamp(0., 1.);
                let expected = if clip.contains(x, y) {
                    (cov * 191.) as u32
                } else {
                    0
                };
                assert_eq!(buf[(y * 64 + x) as usize] & 255, expected, "at {x},{y}");
            }
        }
    }
}

#[test]
fn bounded_stroke_scan_conversion_preserves_the_full_distance_field() {
    for (a, b) in [
        ((-3., 2.), (66., 41.)),
        ((55.4, 47.), (3.8, 1.1)),
        ((-5., 9.3), (68., 13.4)),
        ((30., 32.), (30., 32.)),
        ((32., -90.), (-5., 71.)),
    ] {
        for width in [0.75, 1.5, 3., 12.5] {
            let mut pixels = [0xff000000; 64 * 48];
            let mut s = Surface::over(&mut pixels, 64, 48, ShellThemeV1::MIDNIGHT).unwrap();
            paint::line(&mut s, a, b, width, [255; 3], 255);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx * dx + dy * dy;
            for y in 0..48 {
                for x in 0..64 {
                    let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                    let t = if len > 0. {
                        ((px * dx + py * dy) / len).clamp(0., 1.)
                    } else {
                        0.
                    };
                    let (u, v) = (px - t * dx, py - t * dy);
                    let cov = (width * 0.5 - libm::sqrtf(u * u + v * v) + 0.5).clamp(0., 1.);
                    assert_eq!(pixels[y * 64 + x] & 255, (cov * 255.) as u32, "at {x},{y}");
                }
            }
        }
    }
}

#[test]
fn internet_routes_are_offline_until_an_explicit_matching_open() {
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    Navigation::apply(&mut ui, Action::Scene(World::Internet));
    Navigation::apply(&mut ui, Action::Focus(4));
    assert_eq!(ui.spatial.page_id(), Some(16));
    assert_eq!(ui.spatial.chosen_link(), Some(7));
    assert_eq!(ui.spatial.adjacent_page(false), Some(19));
    for target in [17, 18, 19, 28, 31, 7] {
        Navigation::apply(&mut ui, Action::Link(true));
        assert_eq!(ui.spatial.chosen_link(), Some(target));
        assert_eq!(ui.spatial.take_page_request(), None);
    }
    Navigation::apply(&mut ui, Action::Page(7));
    assert_eq!(ui.spatial.selected, Some(1));
    assert_eq!(ui.spatial.chosen_link(), None);
    Navigation::apply(&mut ui, Action::Open(16));
    assert_eq!(ui.spatial.take_page_request(), None);
    Navigation::apply(&mut ui, Action::Retrace);
    let nasa = ui.spatial;
    assert_eq!(nasa.page_id(), Some(16));
    Navigation::apply(&mut ui, Action::Page(32));
    Navigation::apply(&mut ui, Action::Focus(8));
    Navigation::apply(&mut ui, Action::Export(16));
    assert_eq!(ui.spatial, nasa);
    Navigation::apply(&mut ui, Action::Open(16));
    assert_eq!(
        ui.spatial.take_page_request(),
        Some(("https://www.nasa.gov/", false))
    );
    assert_eq!(ui.spatial.take_page_request(), None);
    ui.spatial.pe_export = true;
    Navigation::apply(&mut ui, Action::Export(16));
    assert_eq!(
        ui.spatial.take_page_request(),
        Some(("https://www.nasa.gov/", true))
    );
    let text = ui.spatial.markdown().unwrap();
    assert!(text.contains("# [NASA](https://www.nasa.gov/)"));
    assert!(text.contains("[NASA ライブ](https://www.nasa.gov/live/)"));
    assert_eq!(text.lines().count(), 8);
    for i in 0..32 {
        Navigation::apply(&mut ui, Action::Page(i));
        assert!(ui.spatial.markdown().unwrap().len() < 4096);
    }
    for i in (15..31).rev() {
        Navigation::apply(&mut ui, Action::Retrace);
        assert_eq!(ui.spatial.page_id(), Some(i));
    }
    Navigation::apply(&mut ui, Action::Retrace);
    assert_eq!(ui.spatial.page_id(), Some(15));
    Navigation::apply(&mut ui, Action::Cinema);
    Navigation::apply(&mut ui, Action::Open(15));
    assert!(ui.spatial.take_page_request().is_none());
    Navigation::apply(&mut ui, Action::Scene(World::Ink));
    assert!(ui.spatial.page_id().is_none());
}

#[test]
fn internet_can_change_course_mid_approach_and_pause_in_flight() {
    let r = rect(0, 0, 1480, 1000);
    let mesh = World::Internet.mesh().unwrap();
    let mut ui = ShellUiV1 {
        view: ShellViewV1::City,
        ..ShellUiV1::REST
    };
    Navigation::apply(&mut ui, Action::Scene(World::Internet));
    let at = |u: &ShellUiV1, t| Camera::new(r, &mesh, &u.spatial, t);
    for i in 0..8 {
        let [x, y] = at(&ui, 1).project(mesh.site(i).unwrap()).unwrap();
        assert!(x > 14. && x < 1466. && y > 105. && y < 939., "{i}: {x},{y}");
    }
    let start = ui;
    Navigation::apply(&mut ui, Action::Focus(3));
    settle(&start, &mut ui, 20, true);
    assert_eq!(at(&ui, 20).eye, at(&start, 20).eye);
    assert!(ui.spatial.moving(820));
    let orig = ui;
    Navigation::apply(&mut ui, Action::Page(0));
    settle(&orig, &mut ui, 820, true);
    assert_eq!(at(&orig, 820).eye, at(&ui, 820).eye);
    let hold = ui.spatial.paused(995);
    assert_eq!(Camera::new(r, &mesh, &hold, 73000).eye, at(&ui, 995).eye);
    assert!(!ui.spatial.moving(3000));
    let mut reduced = start;
    Navigation::apply(&mut reduced, Action::Page(0));
    settle(&start, &mut reduced, 20, false);
    assert_eq!(at(&reduced, 20).eye, at(&ui, 3000).eye);
}

// The dense opening used to request another 513 pages mid-flight. A list
// reserved up front is also an independent check for omitted geometry.
#[test]
fn the_software_flight_keeps_every_brush_without_doubling_a_megabyte() {
    let mesh = World::Daybreak.mesh().unwrap();
    for (w, h) in [(861usize, 634usize), (3840, 2160)] {
        let area = rect(0, 0, w as i32, h as i32);
        for at in [0, 7000, 11000, 19000] {
            let nav = Navigation {
                world: World::Daybreak,
                phase_ms: at,
                ..Navigation::REST
            };
            let cam = Camera::new(area, &mesh, &nav, 0);
            let draw = |preallocate| {
                let mut list = ShellDrawList::new(w, h);
                if preallocate {
                    list.brushes.reserve_exact(50_000);
                }
                let t = at as f32 * 0.001;
                let mut s = Surface {
                    buf: &mut [],
                    scene: Some(&mut list),
                    w,
                    h,
                    th: ShellThemeV1::MIDNIGHT,
                    dots: None,
                    map: None,
                    clip: None,
                };
                render::world(&mut s, area, &cam, mesh).unwrap();
                paper_fallback::draw(&mut s, &cam, &cam.archive_paper(area, t).unwrap());
                list.brushes
            };
            let actual = draw(false);
            let reference = draw(true);
            assert_eq!(actual.len(), reference.len());
            if at == 0 {
                assert!(actual.len() > 16_384);
            }
            assert!(
                actual.capacity() <= 24_576,
                "{w}x{h} at {at}: {} / {}",
                actual.len(),
                actual.capacity()
            );
            for (a, b) in actual.iter().zip(&reference) {
                for (x, y) in [
                    (a.bounds, b.bounds),
                    (a.geometry, b.geometry),
                    (a.params, b.params),
                    (a.color, b.color),
                ] {
                    assert_eq!(x.map(f32::to_bits), y.map(f32::to_bits));
                }
            }
        }
    }
}
