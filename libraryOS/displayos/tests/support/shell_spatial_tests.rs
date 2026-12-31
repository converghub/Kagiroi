//! Exercise the real shell's camera, picking, damage and two renderers.
use super::*;
use shell::spatial::{Action as A, Navigation, World};

#[test]
fn spatial_memo_history_preserves_flight_and_reads_only_retained_observations() {
    use shell::spatial::turns::{self, Browse, Row};
    // Numeric fields from the at_loss/final pair in native-synthesis-1217
    // (full/result.json, SHA-256 b7d1aa7feb344af1a25a03b1238b7a65ad1dbe804d388776ec6028986f4b2b04).
    // The sample gap must not appear as one transfer. This is a host fixture.
    let before = Row {
        turn: 23,
        owners: 0x3110,
        width: [12, 41, 38, 8],
        sent: 46,
        local: 23,
        has_page: true,
        bytes: 14,
        caret: 13,
        preedit: 4,
        ..Row::default()
    };
    let after = Row {
        turn: 32,
        owners: 0x3200,
        width: [12, 25, 51, 8],
        sent: 64,
        local: 32,
        has_page: true,
        bytes: 27,
        caret: 18,
        preedit: 0,
        confirmed: 1,
        generation: 1,
        dropped: 0,
    };
    let (l, mut flying) = viewing(layout(1280, 720), ShellViewV1::City);
    let rest = flying.ui;
    Navigation::apply(&mut flying.ui, A::Tour);
    shell::spatial::settle(&rest, &mut flying.ui, 100, true);
    let open = ShellHitV1::Spatial(A::History(Browse::Toggle));
    assert_eq!(
        shell::shell_hit(&l, &flying, l.main.right() - 398, l.main.y + 27),
        open
    );
    let mut snap = flying;
    let step = |snap: &mut ShellSnapshotV1, choice, ms| {
        let prior = snap.ui;
        let hit = ShellHitV1::Spatial(A::History(choice));
        snap.ui.pressed = hit;
        snap.ui = shell::shell_release(MEASURING, snap.ui, hit).ui;
        shell::spatial::settle(&prior, &mut snap.ui, ms, true);
        snap.anim_ms = ms + 150;
    };
    turns::record(before);
    step(&mut snap, Browse::Toggle, 200);
    turns::record(after);
    assert_eq!(snap.ui.spatial.history.read().unwrap().row, before);
    let dirty = shell::shell_region_changes(&l, &flying, &snap);
    assert!(dirty[REGION_VIEW] && !dirty[REGION_TERMINAL]);
    for choice in [Browse::Older, Browse::Newer, Browse::Latest, Browse::Toggle] {
        assert!((l.main.x..l.main.right()).any(|x| {
            shell::shell_hit(&l, &snap, x, l.main.bottom() - 78)
                == ShellHitV1::Spatial(A::History(choice))
        }));
    }
    step(&mut snap, Browse::Newer, 400);
    let seen = snap.ui.spatial.history.read().unwrap();
    assert_eq!(seen.row, after);
    assert_eq!(seen.before, Some(before));
    assert!(seen.deliveries().is_none());
    assert_eq!((seen.writes, seen.changes), (1, 1));
    let reference = render(&l, &snap);
    let list = shell::shell_draw_list(&l, &snap, None).unwrap();
    assert!(list.brushes.len() <= 50000);
    let mut replay = vec![0; reference.len()];
    assert!(list.render_cpu(&mut replay, l.theme));
    assert!(reference == replay);
    step(&mut snap, Browse::Older, 600);
    assert_eq!(snap.ui.spatial.history.read().unwrap().row, before);
    step(&mut snap, Browse::Latest, 700);
    assert_eq!(snap.ui.spatial.history.read().unwrap().row, after);
    step(&mut snap, Browse::Toggle, 800);
    assert_eq!(snap.ui.spatial, flying.ui.spatial);
    // Keep an Internet link from firing through the instrument.
    Navigation::apply(&mut snap.ui, A::Scene(World::Internet));
    Navigation::apply(&mut snap.ui, A::Page(0));
    step(&mut snap, Browse::Toggle, 900);
    let prior = snap.ui;
    Navigation::apply(&mut snap.ui, A::Open(0));
    Navigation::apply(&mut snap.ui, A::Export(0));
    Navigation::apply(&mut snap.ui, A::Link(true));
    Navigation::apply(&mut snap.ui, A::Page(1));
    assert_eq!(snap.ui.spatial, prior.spatial);
    Navigation::apply(&mut snap.ui, A::Back);
    shell::spatial::settle(&prior, &mut snap.ui, 1000, true);
    assert!(!snap.ui.spatial.history.open());
    assert_eq!(snap.ui.view, ShellViewV1::Terminal);
}

#[test]
fn spatial_return_restores_only_surviving_panes_and_reopens_the_original_editor() {
    use shell::{ShellPaneV1 as Pane, ShellSplitSideV1 as Side};
    let mut ui = shell::ShellUiV1::REST;
    ui.panes = Some(shell::ShellPanesV1::pair(
        Pane::Terminal,
        Pane::Window(41),
        Side::Right,
    ));
    let mut back = shell::ShellUiV1::REST;
    shell::spatial::Desktop::retain(&ui).restore(&mut back, &MEASURING, |id| id == 41);
    assert_eq!(back.panes, ui.panes);
    shell::spatial::Desktop::retain(&ui).restore(&mut back, &MEASURING, |_| false);
    assert_eq!(back.panes, None);
    for view in [ShellViewV1::Parts, ShellViewV1::Settings] {
        let mut prior = shell::ShellUiV1 {
            view,
            ..shell::ShellUiV1::REST
        };
        prior = shell::shell_parts_opened(shell::shell_settings_opened(&MEASURING, prior));
        let mut city = prior;
        city.view = ShellViewV1::City;
        shell::spatial::settle(&prior, &mut city, 100, true);
        city.settings = None;
        city.parts = None;
        city.edit = true;
        Navigation::apply(&mut city, A::Back);
        assert!(city.spatial.returning && !city.edit);
        shell::spatial::Desktop::retain(&prior).restore(&mut city, &MEASURING, |_| true);
        assert_eq!(city.view, view);
        assert_eq!(city.settings, prior.settings);
        assert_eq!(city.parts, prior.parts);
        assert!(city.settings.is_some() || city.parts.is_some());
    }
}

#[test]
fn spatial_controls_step_instead_of_flying_without_motion() {
    let (mut l, snap) = viewing(layout(3840, 2160), ShellViewV1::City);
    let point = (l.main.right() - 200, l.main.y + 24);
    for (motion, action) in [(true, A::Tour), (false, A::Next(true))] {
        l.motion = motion;
        assert_eq!(
            shell::shell_hit(&l, &snap, point.0, point.1),
            ShellHitV1::Spatial(action)
        );
    }
}

#[test]
fn the_same_city_opens_from_the_rail_the_command_and_the_palette() {
    let l = layout(1280, 720);
    let mut snap = sample_snapshot();
    let city = ShellViewV1::City;
    assert_eq!(ShellViewV1::from_name("city"), Some(city));
    assert!(
        shell::shell_palette_entries(&MEASURING, &snap.ui)
            .into_iter()
            .any(|(action, title)| action == shell::ShellActionV1::View(city)
                && title.contains("記憶を編む街"))
    );
    let x = l.rail.x + l.rail.w / 2;
    let hit = ShellHitV1::View(city);
    assert!((l.rail.y..l.rail.bottom()).any(|y| shell::shell_hit(&l, &snap, x, y) == hit));
    snap.ui.pressed = hit;
    let mut ui = shell::shell_release(MEASURING, snap.ui, hit).ui;
    shell::spatial::settle(&snap.ui, &mut ui, 100, true);
    assert_eq!(ui.view, city);
    let l = l.with_view(city);
    assert_eq!(l.term, None);
    let press = ShellHitV1::Spatial(A::Scene(World::Ink));
    ui.pressed = press;
    let cancelled = shell::shell_release(MEASURING, ui, ShellHitV1::Sheet).ui;
    assert_eq!(cancelled.spatial.world, World::Nexus);
    let mut changed = shell::shell_release(MEASURING, ui, press).ui;
    assert_eq!(changed.spatial.world, World::Ink);
    let back = ShellHitV1::Spatial(A::Back);
    changed.pressed = back;
    let desk = shell::shell_release(MEASURING, changed, back).ui;
    assert_eq!(desk.view, ShellViewV1::Terminal);
    assert_eq!(desk.spatial.world, World::Ink);
    assert_eq!(desk.panes, snap.ui.panes);
    assert_eq!(
        shell::shell_release(MEASURING, desk, press).ui.view,
        desk.view
    );
}

#[test]
fn spatial_motion_and_input_damage_the_view_without_touching_the_terminal() {
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::City);
    let mut next = snap;
    Navigation::apply(&mut next.ui, A::Turn(true));
    shell::spatial::settle(&snap.ui, &mut next.ui, 50, true);
    let dirty = shell::shell_region_changes(&l, &snap, &next);
    assert!(dirty[REGION_VIEW]);
    assert!(!dirty[REGION_TERMINAL]);
    snap.anim_ms = 100;
    next = snap;
    next.anim_ms += 16;
    assert!(shell::shell_region_changes(&l, &snap, &next)[REGION_VIEW]);
    assert!(!shell::shell_region_changes(&l, &snap, &snap)[REGION_VIEW]);
    let mut old = render(&l, &snap);
    shell::shell_redraw_regions(
        &mut old,
        &base(&l),
        &l,
        &next,
        &shell::shell_region_changes(&l, &snap, &next),
    );
    assert!(
        old == render(&l, &next),
        "a frame must be identical on full and incremental paths"
    );
}

#[test]
fn all_worlds_fit_one_ink_batch_and_replay_the_software_frame() {
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::City);
    let mut hashes = std::collections::BTreeSet::new();
    for world in [
        World::Nexus,
        World::Corridor,
        World::Ink,
        World::Internet,
        World::Daybreak,
    ] {
        Navigation::apply(&mut snap.ui, A::Scene(world));
        let reference = render(&l, &snap);
        hashes.insert(
            reference
                .iter()
                .step_by(997)
                .fold(0u64, |a, &n| a.rotate_left(11) ^ u64::from(n)),
        );
        let scene = shell::shell_draw_list(&l, &snap, None).unwrap();
        assert!(scene.brushes.len() <= 50000);
        let faces = scene.brushes.iter().filter(|b| b.params[0] == 8.).count();
        assert!(faces > 100, "{world:?} {faces}");
        assert_eq!(
            scene.native_vertices().unwrap().len(),
            288 + scene.brushes.len() * 64
        );
        let mut replay = vec![0; reference.len()];
        assert!(scene.render_cpu(&mut replay, l.theme));
        let first = reference.iter().zip(&replay).position(|(a, b)| a != b);
        assert!(
            first.is_none(),
            "{world:?} mismatch at {:?}",
            first.map(|i| (i % 1280, i / 1280, reference[i], replay[i]))
        );
        if world == World::Daybreak {
            assert!(faces > 16_384, "{faces}");
        }
        if matches!(world, World::Nexus | World::Ink) {
            Navigation::apply(&mut snap.ui, A::Focus(2));
            let hit = shell::shell_hit(&l, &snap, l.main.x + l.main.w / 2, l.main.y + l.main.h / 2);
            assert_eq!(hit, ShellHitV1::Spatial(A::Focus(2)));
        }
    }
    assert_eq!(hashes.len(), 5);
}

#[test]
fn city_refresh_replaces_every_view_pixel_and_spares_its_neighbours() {
    let (l, mut snap) = viewing(layout(1024, 640), ShellViewV1::City);
    let base = base(&l);
    let mut changed = [false; shell::SHELL_REGION_COUNT];
    changed[shell::SHELL_REGION_VIEW] = true;
    let r = shell::shell_region_rect(&l, shell::SHELL_REGION_VIEW);
    for world in [World::Nexus, World::Corridor, World::Ink] {
        Navigation::apply(&mut snap.ui, A::Scene(world));
        let reference = render(&l, &snap);
        let mut frame = vec![0x543210; reference.len()];
        assert_eq!(
            shell::shell_redraw_regions(&mut frame, &base, &l, &snap, &changed),
            1
        );
        for (i, &px) in frame.iter().enumerate() {
            let inside = r.contains(i as i32 % l.w, i as i32 / l.w);
            assert_eq!(
                px,
                if inside { reference[i] } else { 0x543210 },
                "{world:?} {i}"
            );
        }
    }
}

#[test]
fn spatial_hit_testing_tracks_device_scale_and_visible_controls() {
    // Beyond 2x the display contract supports only 3x and 4x.
    assert_eq!(shell::DisplayScale::MIN_QUARTERS, 4);
    assert_eq!(shell::DisplayScale::MAX_QUARTERS, 16);
    for q in 0..=17 {
        let candidate = shell::DisplayScale::from_quarters(q);
        if !matches!(q, 4..=8 | 12 | 16) {
            assert!(candidate.is_none(), "unsupported scale {q}/4");
            continue;
        }
        let scale = candidate.expect("supported display scale");
        assert_eq!(scale.quarters(), q);
        shell::set_shell_scale_for_tests(Some(scale));
        let (l, mut snap) = viewing(layout(3840, 2160), ShellViewV1::City);
        Navigation::apply(&mut snap.ui, A::Focus(1));
        let hit = shell::shell_hit(&l, &snap, l.main.x + l.main.w / 2, l.main.y + l.main.h / 2);
        assert_eq!(hit, ShellHitV1::Spatial(A::Focus(1)));
        assert_eq!(
            shell::shell_hit(
                &l,
                &snap,
                l.main.x + scale.px(40),
                l.main.bottom() - scale.px(25)
            ),
            ShellHitV1::Spatial(A::Scene(World::Nexus))
        );
        shell::set_shell_scale_for_tests(None);
    }
}

#[test]
fn the_fifth_scene_closes_memo_history_and_r_returns_to_the_live_nexus() {
    use shell::spatial::turns::Browse;
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::City);
    let click = |snap: &mut ShellSnapshotV1, x, y, action| {
        let hit = shell::shell_hit(&l, snap, x, y);
        assert_eq!(hit, ShellHitV1::Spatial(action));
        snap.ui.pressed = hit;
        snap.ui = shell::shell_release(MEASURING, snap.ui, hit).ui;
    };
    let history = A::History(Browse::Toggle);
    let r = (l.main.right() - 398, l.main.y + 27);
    click(&mut snap, r.0, r.1, history);
    assert!(snap.ui.spatial.history.open());
    click(
        &mut snap,
        l.main.x + 410,
        l.main.bottom() - 27,
        A::Scene(World::Daybreak),
    );
    assert_eq!(snap.ui.spatial.world, World::Daybreak);
    assert!(!snap.ui.spatial.history.open());
    assert!(snap.ui.spatial.moving(1));
    Navigation::apply(&mut snap.ui, A::Focus(0));
    assert_eq!(snap.ui.spatial.selected, None);
    click(&mut snap, r.0, r.1, history);
    assert_eq!(snap.ui.spatial.world, World::Nexus);
    assert!(snap.ui.spatial.history.open());
}

#[test]
fn the_process_orbit_is_read_only_and_leaves_the_camera_and_memo_controls_intact() {
    use shell::spatial::turns::Browse;
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::City);
    let resting = snap;
    let toggle = ShellHitV1::Spatial(A::Processes);
    let py = l.main.y + 26;
    assert!((l.main.x..l.main.right()).any(|x| shell::shell_hit(&l, &snap, x, py) == toggle));
    snap.ui.pressed = toggle;
    snap.ui = shell::shell_release(MEASURING, snap.ui, toggle).ui;
    assert!(snap.ui.spatial.orbiting());
    for forbidden in [A::Focus(1), A::Open(1), A::Export(1), A::Link(true)] {
        let before = snap.ui;
        Navigation::apply(&mut snap.ui, forbidden);
        assert_eq!(snap.ui.spatial, before.spatial);
    }
    for action in [
        A::Processes,
        A::Cinema,
        A::History(Browse::Toggle),
        A::Scene(World::Internet),
        A::Back,
    ] {
        let mut next = snap.ui;
        Navigation::apply(&mut next, action);
        shell::spatial::settle(&snap.ui, &mut next, 600, true);
        assert!(!next.spatial.orbiting());
        if action == A::Processes {
            assert_eq!(next.spatial, resting.ui.spatial);
        } else {
            let before = next.spatial;
            Navigation::apply(&mut next, A::Processes);
            assert_eq!(next.spatial, before);
        }
    }
    for world in [
        World::Internet,
        World::Corridor,
        World::Ink,
        World::Daybreak,
    ] {
        let mut ui = resting.ui;
        Navigation::apply(&mut ui, A::Scene(world));
        let before = ui.spatial;
        Navigation::apply(&mut ui, A::Processes);
        assert_eq!(before, ui.spatial);
    }
}

#[test]
fn orbit_selection_matches_the_visible_table_and_rejects_a_stale_snapshot() {
    use shell::{ShellNameV1, ShellProcessKindV1, ShellProcessListV1, ShellProcessSeenV1};
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    let entries = [1, 2, 3, 4, 5, 4102].map(|pid| ShellProcessSeenV1 {
        pid,
        group: pid,
        waiting: pid != 2,
        name: ShellNameV1::titled(match pid {
            1 => "OrchestratorOS",
            2 => "DisplayOS",
            3 => "StorageOS",
            4 => "AudioOS",
            5 => "NetworkOS",
            _ => "Memo",
        })
        .unwrap(),
        kind: ShellProcessKindV1::Service,
        stamp: None,
        cpu_permille: (pid == 2).then_some(230),
    });
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::City);
    let list = || shell::set_shell_processes(ShellProcessListV1::of(&entries, 0));
    snap.process_list = list();
    Navigation::apply(&mut snap.ui, A::Processes);
    let empty = snap;
    let waiting = render(&l, &empty);
    snap.process_list = list();
    let dirty = shell::shell_region_changes(&l, &empty, &snap);
    assert!(dirty[REGION_VIEW] && !dirty[REGION_TERMINAL]);
    let reference = render(&l, &snap);
    assert!(reference != waiting);
    let scene = shell::shell_draw_list(&l, &snap, None).unwrap();
    assert!(scene.brushes.len() <= 50_000);
    let mut replay = vec![0; reference.len()];
    assert!(scene.render_cpu(&mut replay, l.theme));
    assert!(reference == replay);
    let mut ink = shell::ShellDrawList::new(l.w as usize, l.h as usize);
    ink.resident_world = true;
    let mut gpu = shell::shell_draw_list_onto(
        ink,
        &l,
        &snap,
        None,
        shell::ShellFrameMotion::REST,
        None,
        |_| true,
    )
    .unwrap();
    assert_eq!(gpu.world.unwrap().layer, World::Nexus as u8);
    assert!(gpu.prepare_scene(true).is_some());
    let next = ShellHitV1::Spatial(A::Process(2));
    // Find the recorded circle for PID 2 instead of hardcoding a pixel.
    let point = scene
        .brushes
        .iter()
        .filter(|b| b.params[0] == 2.)
        .find_map(|b| {
            let x = b.geometry[0] as i32;
            let y = b.geometry[1] as i32;
            (b.geometry[2] >= 10. && shell::shell_hit(&l, &snap, x, y) == next).then_some((x, y))
        })
        .unwrap();
    assert_ne!(shell::shell_hit(&l, &empty, point.0, point.1), next);
    let mut stepped = snap.ui;
    Navigation::apply(&mut stepped, A::Next(true));
    let mut clicked = snap.ui;
    clicked.pressed = next;
    let clicked = shell::shell_release(MEASURING, clicked, next).ui;
    assert_eq!(clicked.spatial, stepped.spatial);
    assert_ne!(clicked.spatial, snap.ui.spatial);
    let _ = list();
    assert_ne!(shell::shell_hit(&l, &snap, point.0, point.1), next);
    assert!(render(&l, &snap) == waiting);
}
