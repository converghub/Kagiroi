//! The desk (`ui::shell::home`): the home with its sky and clock, the frame
//! around it, and what opening something does there.

use super::shell::{
    self, ShellActionV1, ShellBarSignV1, ShellConfigV1, ShellDeskV1, ShellDockPlaceV1,
    ShellFocusV1, ShellFrameV1, ShellHitV1, ShellLayoutV1, ShellMenuTargetV1, ShellSnapshotV1,
    ShellThemePresetV1, ShellToolV1, ShellViewV1,
};
use super::{REGION_SEA, REGION_VIEW, SIZES, base, layout_with, render, sample_snapshot};

const JST: i16 = 540;

pub(super) fn desk(
    w: usize,
    h: usize,
    cfg: &ShellConfigV1,
    view: ShellViewV1,
    clock: u64,
) -> ShellLayoutV1 {
    layout_with(w, h, cfg, true)
        .expect("shell must fit")
        .with_desk(Some(ShellDeskV1::at(
            clock,
            cfg.utc_offset_min,
            shell::shell_dock_room(&shell::ShellDockSetV1::DEFAULT),
        )))
        .with_view(view)
}

/// The programs of the store, as the system offers them to the search.
pub(super) fn offers() -> &'static [shell::ShellOfferV1] {
    let one = |title: &str, name: &str| {
        let line = shell::ShellCommandV1::new(&format!("pkg run {name}")).unwrap();
        shell::ShellOfferV1::new(title, line).unwrap()
    };
    Box::leak(Box::new([
        one("カレンダー", "calendar"),
        one("ファイル", "files"),
        one("電卓", "sums"),
        one("メモ", "memo"),
        one("タイマー", "timer"),
    ]))
}

pub(super) fn on_desk(view: ShellViewV1) -> ShellSnapshotV1 {
    let mut snap = sample_snapshot();
    snap.ui.desk = true;
    snap.ui.view = view;
    snap
}

fn at_hour(snap: &mut ShellSnapshotV1, hour: u64, minute: u64) {
    // A day that begins at midnight in Japan.
    let day = snap.wall_clock_s / 86_400 * 86_400;
    snap.wall_clock_s = day + hour * 3600 + minute * 60 + 86_400 - JST as u64 * 60;
}

#[test]
fn a_right_press_on_the_sea_opens_its_menu() {
    let cfg = ShellConfigV1::DEFAULT;
    let snap = on_desk(ShellViewV1::Home);
    for (w, h) in SIZES {
        let layout = desk(w, h, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        let on = |x: usize, y: usize| {
            let hit = shell::shell_hit(&layout, &snap, x as i32, y as i32);
            shell::shell_menu_target(hit, &snap.ui, false)
        };
        for (x, y) in [
            (w / 8, h * 3 / 4),
            (w * 7 / 8, h * 3 / 4),
            (w * 7 / 8, h / 4),
            (w / 8, h / 6),
        ] {
            assert_eq!(on(x, y), Some(ShellMenuTargetV1::Sea), "{w}x{h}: {x},{y}");
        }
        // The field to search in is not the sea.
        let field = (0..h)
            .flat_map(|y| (0..w).step_by(8).map(move |x| (x, y)))
            .find(|(x, y)| {
                shell::shell_hit(&layout, &snap, *x as i32, *y as i32)
                    == ShellHitV1::Tool(ShellToolV1::Palette)
                    && *y > h / 8
            });
        if let Some((x, y)) = field {
            assert_eq!(on(x, y), None);
        }
    }
    // The bench has no sea, and its terminal has a menu of its own.
    let bench = shell::ShellUiV1::default();
    assert_eq!(
        shell::shell_menu_target(ShellHitV1::None, &bench, false),
        None
    );
    assert_eq!(
        shell::shell_menu_target(ShellHitV1::None, &bench, true),
        Some(ShellMenuTargetV1::Terminal(None))
    );
}

#[test]
fn a_desk_keeps_what_it_shows_between_its_bar_and_the_dock() {
    for (w, h) in SIZES {
        for place in [
            ShellDockPlaceV1::Left,
            ShellDockPlaceV1::Bottom,
            ShellDockPlaceV1::Right,
        ] {
            let l = layout_with(w, h, &ShellConfigV1::DEFAULT, true)
                .unwrap()
                .with_desk(Some(ShellDeskV1::at(0, 0, (place, 92))));
            // The settings lie in the middle of what the others fill, no
            // larger than what they hold.
            let settings = l.with_view(ShellViewV1::Settings).main;
            let l = l.with_view(ShellViewV1::Updates);
            let around = |a: i32, b: i32| (a - b).abs() <= 1;
            assert!(settings.w <= 992 && settings.h <= 760, "{w}x{h}");
            assert!(
                around(settings.x - l.main.x, l.main.right() - settings.right())
                    && around(settings.y - l.main.y, l.main.bottom() - settings.bottom()),
                "{w}x{h} {place:?}: {settings:?} in {:?}",
                l.main
            );
            let (left, right) = (l.main.x, l.w - l.main.right());
            let (above, below) = (l.main.y, l.h - l.main.bottom());
            assert_eq!(above, l.top.h, "{w}x{h}: right under the bar");
            let edges = [left, below, right];
            let docked = [
                ShellDockPlaceV1::Left,
                ShellDockPlaceV1::Bottom,
                ShellDockPlaceV1::Right,
            ]
            .iter()
            .position(|p| *p == place)
            .unwrap();
            for (at, edge) in edges.iter().enumerate() {
                assert_eq!(
                    *edge,
                    if at == docked { 92 } else { 18 },
                    "{w}x{h} {place:?}"
                );
            }
            assert!(l.rail.is_empty() && l.side.is_empty());
            assert_eq!(l.panels.iter().flatten().count(), 0);
            assert_eq!(l.tray.iter().flatten().count(), 0);
        }
    }
}

#[test]
fn a_dock_at_the_left_stands_beside_the_time_and_the_field() {
    let cfg = ShellConfigV1::DEFAULT;
    let snap = on_desk(ShellViewV1::Home);
    let edge = |w: usize, h: usize, place, room: u8| {
        let layout = layout_with(w, h, &cfg, true)
            .unwrap()
            .with_desk(Some(ShellDeskV1::at(0, 0, (place, room))))
            .with_view(ShellViewV1::Home);
        // Below the bar, whose glass is the same press.
        (0..w as i32).find(|x| {
            (h as i32 / 8..h as i32).step_by(6).any(|y| {
                shell::shell_hit(&layout, &snap, *x, y) == ShellHitV1::Tool(ShellToolV1::Palette)
            })
        })
    };
    for (w, h) in SIZES {
        let at_rest = edge(w, h, ShellDockPlaceV1::Bottom, 92).expect("a field");
        let beside = edge(w, h, ShellDockPlaceV1::Left, 92).expect("a field");
        assert!(beside > 92 + 16, "{w}x{h}: {beside}");
        assert!(beside >= at_rest, "{w}x{h}");
        // One that comes only to the edge takes no room of the time's.
        assert_eq!(edge(w, h, ShellDockPlaceV1::Left, 0), Some(at_rest));
        assert_eq!(edge(w, h, ShellDockPlaceV1::Right, 92), Some(at_rest));
    }
}

#[test]
fn the_terminal_of_a_desk_has_its_grid_on_the_sheet() {
    for (w, h) in SIZES {
        let l = desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Terminal, 0);
        let term = l.term.expect("the terminal is shown");
        assert!(l.main.x < term.x && term.right() < l.main.right());
        assert!(l.main.y < term.y && term.bottom() < l.main.bottom());
        assert_eq!(term.y % l.cell.1, 0);
        assert!(
            desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Home, 0)
                .term
                .is_none()
        );
    }
}

/// The home of `layout` as it is `age` milliseconds after a press at `at`,
/// or without one.
fn after_press(layout: &ShellLayoutV1, at: (usize, usize), age: Option<u64>) -> ShellSnapshotV1 {
    const NOW: u64 = 100_000;
    let mut snap = on_desk(ShellViewV1::Home);
    snap.anim_ms = NOW;
    let (x, y) = (at.0 as i32, at.1 as i32);
    let hit = shell::shell_hit(layout, &snap, x, y);
    snap.ui.ripple = age.and_then(|age| shell::ShellPressV1::ripple(layout, hit, x, y, NOW - age));
    snap
}

#[test]
fn a_press_on_the_sea_sends_rings_of_light_over_it_and_leaves_it_as_it_was() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    for (w, h) in SIZES {
        let l = desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Home, clock);
        let at = (w * 5 / 8, h * 3 / 4);
        let still = render(&l, &after_press(&l, at, None));
        let sea = shell::shell_region_rect(&l, REGION_SEA);
        assert!(!sea.is_empty() && sea.contains(at.0 as i32, at.1 as i32));
        let mut before = 0;
        for age in [80u64, 400, 1_000, 1_800] {
            let snap = after_press(&l, at, Some(age));
            assert!(snap.ui.ripple.is_some_and(|press| press.sea), "{w}x{h}");
            let waved = render(&l, &snap);
            let mut far = 0;
            for (i, _) in still
                .iter()
                .zip(&waved)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
            {
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                assert!(sea.contains(x, y), "{w}x{h} at {age} ms: {x},{y}");
                far = far.max((x - at.0 as i32).abs());
            }
            assert!(
                far > before,
                "{w}x{h}: at {age} ms the rings are {far} away, after {before}"
            );
            before = far;
        }
        // It ends, and nothing of it is left: neither in a whole frame nor
        // in the one that follows its last.
        let mut end = after_press(&l, at, Some(2_600));
        assert!(render(&l, &end) == still, "{w}x{h}");
        end.anim_ms += 100;
        assert!(end.ui.ripple.is_some_and(|press| !press.runs(end.anim_ms)));
    }
}

#[test]
fn a_frame_of_the_wave_is_the_same_drawn_over_the_last_one() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    let l = desk(1280, 720, &ShellConfigV1::DEFAULT, ShellViewV1::Home, clock);
    let (at, under) = ((900, 560), base(&l));
    let mut last = after_press(&l, at, None);
    let mut frame = render(&l, &last);
    for age in [120u64, 420, 1_300, 2_400, 2_640, 3_000, 3_100] {
        let mut next = after_press(&l, at, Some(age));
        // The clock of what moves goes on.
        next.anim_ms = 100_000 + age;
        next.ui.ripple = next.ui.ripple.map(|press| shell::ShellPressV1 {
            at_ms: 100_000,
            ..press
        });
        // While it runs, and once more to take the last of it away.
        let stirs = [&last, &next]
            .iter()
            .any(|snap| snap.ui.ripple.is_some_and(|p| p.runs(snap.anim_ms)));
        assert_eq!(stirs, age < 3_100);
        let changed = shell::shell_region_changes(&l, &last, &next);
        for (region, changed) in changed.iter().enumerate() {
            assert_eq!(
                *changed,
                region == REGION_SEA && stirs,
                "region {region} at {age} ms"
            );
        }
        shell::shell_redraw_regions(&mut frame, &under, &l, &next, &changed);
        assert!(frame == render(&l, &next), "{age} ms");
        last = next;
    }
}

#[test]
fn only_the_sea_of_the_home_answers_a_press_with_a_wave() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    for (w, h) in SIZES {
        let l = desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Home, clock);
        // The sky, and the field that is searched in.
        assert_eq!(
            after_press(&l, (w * 5 / 8, h / 3), Some(100)).ui.ripple,
            None
        );
        let field = (0..h)
            .find(|y| {
                shell::shell_hit(&l, &on_desk(ShellViewV1::Home), w as i32 / 8, *y as i32)
                    == ShellHitV1::Tool(ShellToolV1::Palette)
            })
            .expect("the home has its field");
        let pressed = after_press(&l, (w / 8, field + 8), Some(100));
        assert_eq!(pressed.ui.ripple, None);
        // A page lies where the sea was.
        let page = desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Settings, clock);
        let hit = ShellHitV1::Sheet;
        let (x, y) = (w as i32 / 2, h as i32 - 4);
        assert!(!shell::ShellPressV1::ripple(&page, hit, x, y, 1).is_some_and(|press| press.sea));
        // And the bench has none.
        let bench = layout_with(w, h, &ShellConfigV1::DEFAULT, true).unwrap();
        assert!(!shell::ShellPressV1::ripple(&bench, hit, x, y, 1).is_some_and(|press| press.sea));
    }
}

#[test]
fn the_sea_lies_open_under_a_window_that_takes_the_whole_work_area() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    for (w, h) in SIZES {
        let on = |view| desk(w, h, &ShellConfigV1::DEFAULT, view, clock);
        let (home, tile) = (base(&on(ShellViewV1::Home)), on(ShellViewV1::Tile));
        // Before the window is there, what is seen is the sea, not a page.
        assert!(base(&tile) == home, "{w}x{h}");
        // Side by side, each window has its place marked from the start.
        let pair = shell::ShellPanesV1::pair(
            shell::ShellPaneV1::Window(40),
            shell::ShellPaneV1::Window(41),
            shell::ShellSplitSideV1::Right,
        );
        assert!(base(&tile.with_panes(Some(pair))) != home, "{w}x{h}");
        assert!(base(&on(ShellViewV1::Terminal)) != home, "{w}x{h}");
    }
}

#[test]
fn the_gpu_draws_the_wave_from_the_same_grains_and_has_room_for_them() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    for (w, h) in SIZES {
        let l = desk(w, h, &ShellConfigV1::DEFAULT, ShellViewV1::Home, clock);
        let snap = after_press(&l, (w * 5 / 8, h * 3 / 4), Some(900));
        let list = shell::shell_draw_list(&l, &snap, None).expect("the home is recorded");
        assert!(
            list.brushes.len() < 45_000,
            "{w}x{h}: {}",
            list.brushes.len()
        );
        let mut image = vec![0; w * h];
        assert!(list.render_cpu(&mut image, l.theme));
        assert!(image == render(&l, &snap), "{w}x{h}");
    }
}

#[test]
fn the_native_list_keeps_the_sky_but_records_the_wave_again() {
    let cfg = ShellConfigV1::DEFAULT;
    let record = |list, layout: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        shell::shell_draw_list_onto(
            list,
            layout,
            snap,
            None,
            shell::ShellFrameMotion::REST,
            None,
            |_| true,
        )
        .unwrap()
    };
    for scale in [1, 2] {
        shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(4 * scale));
        let w = 1280 * scale as usize;
        let h = 720 * scale as usize;
        let now = 8 * 3600 + 9 * 60;
        let layout = desk(w, h, &cfg, ShellViewV1::Home, now);
        let at = (w * 5 / 8, h * 3 / 4);
        let wave = after_press(&layout, at, Some(900));
        assert!(wave.ui.ripple.is_some_and(|press| press.sea));
        let mut first = shell::shell_draw_list(&layout, &wave, None).unwrap();
        let ptr = first.brushes.as_ptr();
        let all = first.brushes.len();
        let mut sky = first.take_sky().expect("sky of an open sea");
        assert_eq!(ptr, sky.brushes.as_ptr());
        assert!((1..all).contains(&sky.brushes.len()));
        assert!(sky.atlas.is_empty());

        // Mark one brush to distinguish retention from re-recording.
        let color = sky.brushes[0].color;
        sky.brushes[0].color[0] = -1.;
        let later = after_press(&layout, at, None);
        let mut next = record(sky, &layout, &later);
        assert_eq!(next.brushes[0].color[0], -1.);
        next.brushes[0].color = color;
        let fresh = shell::shell_draw_list(&layout, &later, None).unwrap();
        assert!(next.brush_bytes() == fresh.brush_bytes());
        assert!(next.atlas == fresh.atlas);

        // Crossing into the next ten minutes, changing the light or
        // opening a sheet must all discard the old sky.
        let light = cfg.with_light(shell::ShellLightV1::Ember);
        for changed in [
            desk(w, h, &cfg, ShellViewV1::Home, now + 60),
            desk(w, h, &light, ShellViewV1::Home, now),
            desk(w, h, &cfg, ShellViewV1::Terminal, now),
        ] {
            let mut sky = shell::shell_draw_list(&layout, &later, None)
                .unwrap()
                .take_sky()
                .unwrap();
            sky.brushes[0].color[0] = -1.;
            let snap = on_desk(changed.view);
            let got = record(sky, &changed, &snap);
            let expected = shell::shell_draw_list(&changed, &snap, None).unwrap();
            assert!(got.brush_bytes() == expected.brush_bytes());
            assert!(got.atlas == expected.atlas);
        }
        shell::set_shell_scale_for_tests(None);
    }
}

#[test]
fn no_faint_grain_of_the_sea_lies_on_a_bright_one() {
    let clock = on_desk(ShellViewV1::Home).wall_clock_s;
    let l = desk(1280, 720, &ShellConfigV1::DEFAULT, ShellViewV1::Home, clock);
    let sea = shell::shell_region_rect(&l, REGION_SEA);
    let list = shell::shell_draw_list(&l, &after_press(&l, (800, 540), None), None).unwrap();
    // How opaque they are, in the order they are drawn.
    let grains: Vec<f32> = list
        .brushes
        .iter()
        .filter(|brush| brush.params[0] == 2.0 && brush.geometry[1] >= sea.y as f32 + 2.0)
        .map(|brush| brush.color[3])
        .collect();
    // One of strength 0.3, the first that counts as bright.
    let least = 0.52 * 255.0 - 0.0005;
    let bright = grains
        .iter()
        .position(|a| *a >= least)
        .expect("bright ones");
    assert!(bright > 1_000 && grains.len() - bright > 200, "{bright}");
    let faint = grains[bright..].iter().position(|a| *a < least);
    assert_eq!(
        faint,
        None,
        "{bright} of {}: {:?}",
        grains.len(),
        &grains[bright..][..8]
    );
}

/// The round marks of a recorded frame, in device pixels: middle and radius.
fn discs(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<(f32, f32, f32)> {
    const CIRCLE: f32 = 2.0;
    shell::shell_draw_list(layout, snap, None)
        .expect("the desk is recorded")
        .brushes
        .iter()
        .filter(|brush| brush.params[0] == CIRCLE)
        .map(|brush| (brush.geometry[0], brush.geometry[1], brush.geometry[2]))
        .collect()
}

#[test]
fn on_a_finer_display_the_grains_of_the_sky_stand_at_even_distances() {
    // Two device pixels to a unit: a grain need not stand on whole units,
    // where a row 6.4 apart would go 6, 7, 6, 6, 7.
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    let snap = on_desk(ShellViewV1::Home);
    let l = desk(
        2560,
        1440,
        &ShellConfigV1::DEFAULT,
        ShellViewV1::Home,
        snap.wall_clock_s,
    );
    let pitch = 6.4 * 2.0;
    // The upper right of the sky: no figure of the clock stands there.
    let mut sky: Vec<_> = discs(&l, &snap)
        .into_iter()
        .filter(|(x, y, r)| {
            (1_500.0..2_500.0).contains(x) && (120.0..780.0).contains(y) && *r >= 1.5
        })
        .collect();
    shell::set_shell_scale_for_tests(None);
    sky.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
    let mut pairs = 0;
    for two in sky.windows(2) {
        let (a, b) = (two[0], two[1]);
        // The sun's own grains are larger and stand closer.
        if a.1 != b.1 || a.2 > 5.0 || b.2 > 5.0 || b.0 - a.0 < pitch * 0.9 {
            continue;
        }
        let apart = (b.0 - a.0) / pitch;
        assert!((apart - apart.round()).abs() < 0.01, "{a:?} {b:?}");
        pairs += 1;
    }
    assert!(pairs > 500, "{pairs}");
}

#[test]
fn the_sun_is_round_and_the_same_on_both_sides() {
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = JST;
    let mut snap = on_desk(ShellViewV1::Home);
    at_hour(&mut snap, 12, 0);
    for quarters in [4, 8] {
        let k = quarters as usize / 4;
        shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(quarters));
        let l = desk(
            1280 * k,
            720 * k,
            &cfg,
            ShellViewV1::Home,
            snap.wall_clock_s,
        );
        // At noon it stands at its highest: here, in units.
        let k = k as f32;
        let (cx, cy) = (1280.0 * 0.74 * k, 110.0 * k);
        let sun: Vec<_> = discs(&l, &snap)
            .into_iter()
            .map(|(x, y, r)| (x - cx, y - cy, r))
            .filter(|(x, y, _)| x * x + y * y < (47.0 * k) * (47.0 * k))
            .collect();
        shell::set_shell_scale_for_tests(None);
        assert!(sun.len() > 300, "{}", sun.len());
        // Without a scale a grain lies on the pixel nearest to its place.
        let near = if quarters == 4 { 1.01 } else { 0.51 };
        for (x, y, r) in &sun {
            let twin = sun.iter().any(|(tx, ty, tr)| {
                (tx + x).abs() < near && (ty - y).abs() < near && (tr - r).abs() < 0.02
            });
            assert!(twin, "at {quarters}: {x} {y} {r} has no twin");
        }
        // As far out in every direction.
        let reach = |of: fn(&(f32, f32, f32)) -> f32| sun.iter().map(of).fold(0.0f32, f32::max);
        let sides = [
            reach(|s| s.0 + s.2),
            reach(|s| -s.0 + s.2),
            reach(|s| s.1 + s.2),
            reach(|s| -s.1 + s.2),
        ];
        let (least, most) = (
            sides.iter().copied().fold(f32::MAX, f32::min),
            sides.iter().copied().fold(0.0, f32::max),
        );
        assert!(most - least < 2.5 * k, "{sides:?}");
    }
}

#[test]
fn the_sky_follows_the_clock_every_ten_minutes() {
    let mut snap = on_desk(ShellViewV1::Home);
    let step = |snap: &ShellSnapshotV1| {
        ShellDeskV1::at(snap.wall_clock_s, JST, (ShellDockPlaceV1::Bottom, 92)).step
    };
    at_hour(&mut snap, 6, 0);
    assert_eq!(step(&snap), 36);
    at_hour(&mut snap, 6, 9);
    assert_eq!(step(&snap), 36, "nothing is drawn again within ten minutes");
    at_hour(&mut snap, 23, 59);
    assert_eq!(step(&snap), 143);
    // Without a clock it is evening, and the home names no time.
    assert_eq!(
        ShellDeskV1::at(0, JST, (ShellDockPlaceV1::Bottom, 92)).step,
        126
    );
}

#[test]
fn the_home_is_still_until_its_minute_ends() {
    let mut snap = on_desk(ShellViewV1::Home);
    at_hour(&mut snap, 21, 4);
    let l = desk(
        1280,
        720,
        &ShellConfigV1::DEFAULT,
        ShellViewV1::Home,
        snap.wall_clock_s,
    );
    let mut later = snap;
    later.wall_clock_s += 1;
    later.uptime_ms += 1000;
    later.anim_ms = snap.anim_ms;
    later.fps = 12;
    // The panels, behind the last of these, are not on a desk.
    let changed = &shell::shell_region_changes(&l, &snap, &later)[..=REGION_VIEW];
    assert!(
        !changed.iter().any(|c| *c),
        "a second changes nothing: {:?}",
        changed
            .iter()
            .enumerate()
            .filter(|(_, c)| **c)
            .map(|(at, _)| at)
            .collect::<Vec<_>>()
    );
    later.wall_clock_s = snap.wall_clock_s + 60;
    assert!(shell::shell_region_changes(&l, &snap, &later)[REGION_VIEW]);
}

#[test]
fn on_a_desk_what_has_a_window_opens_on_the_home() {
    let run = |line: &str| {
        let mut cfg = ShellConfigV1::DEFAULT;
        cfg.apps[0] = shell::parse_shell_app("one", &format!("ひとつ | {line}")).expect("an entry");
        let mut ui = shell::ShellUiV1::REST;
        ui.desk = true;
        ui.view = ShellViewV1::Updates;
        shell::shell_act(cfg, ui, ShellActionV1::Launch(0))
    };
    let window = run("pkg run memo");
    assert_eq!(window.ui.view, ShellViewV1::Home);
    assert_eq!(window.focus, None, "the window takes the keyboard itself");
    assert!(window.run.is_some());
    let words = run("ls /");
    assert_eq!(words.ui.view, ShellViewV1::Terminal);
    assert_eq!(words.focus, Some(ShellFocusV1::Terminal));
}

#[test]
fn a_line_that_opens_a_window_is_told_by_the_way_it_is_written() {
    let line = |s: &str| shell::ShellCommandV1::new(s).unwrap().opens_window();
    assert!(line("pkg run memo"));
    assert!(line("open notes"));
    for terminal in [
        "ls",
        "pkg list",
        "opening",
        "open a; ls",
        "pkg run memo > /x",
        "pkg run memo | wc",
    ] {
        assert!(!line(terminal), "{terminal}");
    }
}

#[test]
fn the_field_and_the_mark_answer_on_the_home() {
    let mut snap = on_desk(ShellViewV1::Home);
    at_hour(&mut snap, 21, 4);
    for (w, h) in SIZES {
        let l = desk(
            w,
            h,
            &ShellConfigV1::DEFAULT,
            ShellViewV1::Home,
            snap.wall_clock_s,
        );
        let mark = shell::shell_hit(&l, &snap, 24, 20);
        assert_eq!(mark, ShellHitV1::Sign(ShellBarSignV1::Machine));
        let mut found = 0;
        for y in (l.top.h..l.h).step_by(4) {
            for x in (0..l.w).step_by(4) {
                match shell::shell_hit(&l, &snap, x, y) {
                    ShellHitV1::Tool(ShellToolV1::Palette) => found += 1,
                    ShellHitV1::Sheet => {}
                    other => panic!("{w}x{h}: {other:?} at {x},{y}"),
                }
            }
        }
        assert!(found > 300, "{w}x{h}: the field is there to press");
    }
}

#[test]
fn the_frame_is_kept_only_when_it_says_something() {
    let text = |cfg: &ShellConfigV1| {
        let mut out = String::new();
        shell::write_shell_config(cfg, &mut out).unwrap();
        out
    };
    assert!(!text(&ShellConfigV1::DEFAULT).contains("frame"));
    for frame in [ShellFrameV1::Desk, ShellFrameV1::Bench] {
        let cfg = ShellConfigV1::DEFAULT.with_frame(frame);
        assert_eq!(shell::parse_shell_config(&text(&cfg)).unwrap(), cfg);
    }
    assert!(ShellFrameV1::Auto.is_desk(true) && !ShellFrameV1::Auto.is_desk(false));
}

/// The sign that closes a page stands on every page of a desk, inside the
/// page, and brings back the home; the bench has its rail for that.
#[test]
fn every_page_of_a_desk_has_a_sign_that_closes_it() {
    let cfg = ShellConfigV1::DEFAULT;
    for view in [
        ShellViewV1::Settings,
        ShellViewV1::System,
        ShellViewV1::Processes,
        ShellViewV1::Updates,
    ] {
        let mut snap = on_desk(view);
        snap.ui = shell::shell_settings_opened(&cfg, snap.ui);
        for (w, h) in SIZES {
            let l = desk(w, h, &cfg, view, snap.wall_clock_s);
            let spots: Vec<(i32, i32)> = (0..h as i32)
                .step_by(4)
                .flat_map(|y| (0..w as i32).step_by(4).map(move |x| (x, y)))
                .filter(|(x, y)| shell::shell_hit(&l, &snap, *x, *y) == ShellHitV1::Leave)
                .collect();
            assert!(spots.len() >= 16, "{view:?} at {w}x{h}: {}", spots.len());
            let main = l.main;
            assert!(spots.iter().all(|(x, y)| main.contains(*x, *y)));
        }
        let mut ui = snap.ui;
        ui.pressed = ShellHitV1::Leave;
        let left = shell::shell_release(cfg, ui, ShellHitV1::Leave);
        assert_eq!(left.ui.view, ShellViewV1::Home, "{view:?}");
        let bench = layout_with(1280, 720, &cfg, true).unwrap().with_view(view);
        let mut there = snap;
        there.ui.desk = false;
        let none = (0..720).step_by(4).all(|y| {
            (0..1280)
                .step_by(4)
                .all(|x| shell::shell_hit(&bench, &there, x, y) != ShellHitV1::Leave)
        });
        assert!(none, "{view:?} on the bench");
    }
}

#[test]
fn home_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let write = |name: &str, l: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in render(l, snap) {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    let mut cfg = ShellConfigV1::DEFAULT;
    cfg.utc_offset_min = JST;
    let mut snap = on_desk(ShellViewV1::Home);
    for (hour, minute) in [(6, 10), (12, 34), (17, 28), (21, 4)] {
        at_hour(&mut snap, hour, minute);
        let l = desk(1920, 1080, &cfg, ShellViewV1::Home, snap.wall_clock_s);
        write(&format!("home_{hour:02}"), &l, &snap);
    }
    let l = desk(1280, 720, &cfg, ShellViewV1::Home, snap.wall_clock_s);
    write("home_small", &l, &snap);
    // On a display with two pixels to a unit, as most are.
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    for preset in ShellThemePresetV1::ALL {
        let own = cfg.with_theme_kept(preset);
        for hour in [6, 12, 17, 21] {
            at_hour(&mut snap, hour, 20);
            let l = desk(2560, 1440, &own, ShellViewV1::Home, snap.wall_clock_s);
            write(&format!("home2_{}_{hour:02}", preset.name()), &l, &snap);
        }
    }
    let l = desk(2560, 1440, &cfg, ShellViewV1::Home, snap.wall_clock_s);
    for age in [250, 900, 1_700] {
        let mut waved = after_press(&l, (1500, 1080), Some(age));
        waved.wall_clock_s = snap.wall_clock_s;
        write(&format!("home2_wave_{age}"), &l, &waved);
    }
    shell::set_shell_scale_for_tests(None);
    for view in [
        ShellViewV1::Settings,
        ShellViewV1::Terminal,
        ShellViewV1::Updates,
    ] {
        let l = desk(1920, 1080, &cfg, view, snap.wall_clock_s);
        let mut snap = snap;
        snap.ui.view = view;
        snap.ui = shell::shell_settings_opened(&cfg, snap.ui);
        write(&format!("desk_{}", view.name()), &l, &snap);
    }
    let paper = cfg.with_theme_kept(ShellThemePresetV1::Paper);
    let l = desk(1920, 1080, &paper, ShellViewV1::Settings, snap.wall_clock_s);
    let mut snap = snap;
    snap.ui.view = ShellViewV1::Settings;
    snap.ui = shell::shell_settings_opened(&paper, snap.ui);
    write("desk_paper", &l, &snap);
}

/// A desk's places are found by their plain names, and at home with windows
/// over it the home is where those go away.
#[test]
fn a_desk_is_searched_by_the_names_of_its_places() {
    let cfg = ShellConfigV1::DEFAULT;
    let mut ui = sample_snapshot().ui;
    (ui.desk, ui.view) = (true, ShellViewV1::Home);
    let window = |visible| shell::ShellWindowV1 {
        id: 90,
        title: "メモ",
        focused: visible,
        visible,
        ..shell::ShellWindowV1::EMPTY
    };
    let found = |ui: &shell::ShellUiV1, windows: &[shell::ShellWindowV1], typed: &str| {
        let mut out = shell::shell_palette_toggled(cfg, *ui);
        out.ui.palette = out
            .ui
            .palette
            .map(|open| open.with_windows(&cfg, &out.ui, windows));
        for ch in typed.chars() {
            out = shell::shell_palette_key(cfg, out.ui, shell::ShellPaletteKeyV1::Char(ch));
        }
        shell::shell_palette_key(cfg, out.ui, shell::ShellPaletteKeyV1::Enter)
    };
    assert_eq!(found(&ui, &[], "terminal").ui.view, ShellViewV1::Terminal);
    assert_eq!(found(&ui, &[], "settings").ui.view, ShellViewV1::Settings);
    let bare = found(&ui, &[window(true)], "home");
    assert_eq!((bare.ui.view, bare.clear), (ShellViewV1::Home, true));
    // With nothing in view there is nothing to put away.
    assert!(!found(&ui, &[window(false)], "home").clear);
    ui.view = ShellViewV1::Settings;
    let back = found(&ui, &[window(true)], "home");
    assert_eq!((back.ui.view, back.clear), (ShellViewV1::Home, false));
}

/// The terminal of a desk is a page in front of the windows: what is gone to
/// from there lies over it, and every other page is left for the home.
#[test]
fn a_window_is_gone_to_over_the_terminal_or_the_home() {
    let cfg = ShellConfigV1::DEFAULT;
    let mut ui = sample_snapshot().ui;
    let picked = |ui: &shell::ShellUiV1| {
        let mut held = *ui;
        held.pressed = ShellHitV1::Tab(Some(90));
        let tab = shell::shell_release(cfg, held, ShellHitV1::Tab(Some(90)));
        let found = shell::shell_act(cfg, *ui, ShellActionV1::Window(90));
        assert_eq!(tab.ui.view, found.ui.view);
        assert_eq!(tab.focus, Some(ShellFocusV1::WindowId(90)));
        tab.ui.view
    };
    for (desk, view, ground, behind) in [
        (true, ShellViewV1::Home, ShellViewV1::Home, false),
        (true, ShellViewV1::Terminal, ShellViewV1::Terminal, true),
        (true, ShellViewV1::Settings, ShellViewV1::Home, true),
        (true, ShellViewV1::Updates, ShellViewV1::Home, true),
        (false, ShellViewV1::Terminal, ShellViewV1::Terminal, false),
        (false, ShellViewV1::Settings, ShellViewV1::Terminal, true),
    ] {
        (ui.desk, ui.view) = (desk, view);
        assert_eq!(picked(&ui), ground, "{desk} {view:?}");
        assert_eq!(ui.covers_windows(), behind, "{desk} {view:?}");
    }
}

/// The mark leads home, and pressed again there it clears it.
#[test]
fn the_mark_clears_the_home_when_it_is_shown_already() {
    let cfg = ShellConfigV1::DEFAULT;
    let mut ui = sample_snapshot().ui;
    let mark = ShellHitV1::View(ShellViewV1::Home);
    for (view, clears) in [(ShellViewV1::Settings, false), (ShellViewV1::Home, true)] {
        (ui.desk, ui.view, ui.pressed) = (true, view, mark);
        let out = shell::shell_release(cfg, ui, mark);
        assert_eq!((out.ui.view, out.clear), (ShellViewV1::Home, clears));
        assert_eq!(out.focus, Some(ShellFocusV1::Terminal));
    }
}
