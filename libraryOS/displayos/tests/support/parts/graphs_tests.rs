//! Host tests of the graphs group's parts. Written by the graphs group alone;
//! included by `shell_parts_tests.rs`, whose helpers (`index_of`, `probe`,
//! `trying`, `viewing_parts`, `choosing`) they may use. The checks every
//! part passes (inside its rectangle, still at rest, its controls inside
//! it, the table in `PARTS.md`) run there for every registered part; here go
//! the checks of what one part does.

use super::super::shell::{
    self, ShellPartGroupV1, ShellPartProbeV1, ShellPartStateV1 as State, ShellPartsTryV1,
    ShellRect, ShellThemePresetV1, ShellThemeV1,
};
use super::{index_of, probe, trying};

/// The graphs group's parts, by their place among all parts.
fn graphs() -> Vec<(usize, &'static str)> {
    shell::shell_parts_registered()
        .iter()
        .enumerate()
        .filter(|(_, part)| part.group == ShellPartGroupV1::Graphs)
        .map(|(index, part)| (index, part.id))
        .collect()
}

/// The controls of the sample to try of part `index` as `tried` left it
/// at `at_ms`, in a rectangle at the origin.
fn controls_of(index: usize, tried: &ShellPartsTryV1, at_ms: u64) -> Vec<ShellRect> {
    let th = ShellThemeV1::MIDNIGHT;
    let (w, h) = shell::shell_part_size(&th, index, true).expect("a sample to try");
    shell::shell_part_controls(
        &th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        &trying(*tried, at_ms),
    )
}

/// Draws part `index` as `p` asks in the look `th` on its own surface.
fn pixels(th: ShellThemeV1, index: usize, try_it: bool, p: &ShellPartProbeV1) -> Vec<u32> {
    let (w, h) = shell::shell_part_size(&th, index, try_it).unwrap();
    let mut buf = vec![0xFF00_0000; (w * h) as usize];
    shell::shell_part_draw(
        &mut buf,
        w as usize,
        h as usize,
        th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        p,
        th.tile,
    );
    buf
}

#[test]
fn every_graphs_part_is_compact_enough_for_the_parts_view() {
    // The parts view scrolls a bounded list: a graph keeps its cells small
    // enough that two stand side by side in a 1024 wide screen (its work
    // area is 652 wide there: two stages of 276 + 24 and the gap fit).
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        for (index, id) in graphs() {
            let (w, h) = shell::shell_part_size(&th, index, false).unwrap();
            assert!(w <= 276 && h <= 200, "{id} is {w}x{h} in {preset:?}");
            if let Some((tw, th_)) = shell::shell_part_size(&th, index, true) {
                assert!(tw <= 276 && th_ <= 200, "{id}'s sample is {tw}x{th_}");
            }
        }
    }
}

#[test]
fn every_graphs_part_can_be_worked_by_keyboard_and_a_choice_shows() {
    // Every node or row a graph offers is a control the keyboard steps
    // through; choosing one changes what the part shows, choosing it again
    // takes the choice back.
    let th = ShellThemeV1::MIDNIGHT;
    for (index, id) in graphs() {
        let start = ShellPartsTryV1::start(index as u16, 1_000);
        let controls = controls_of(index, &start, 2_000);
        assert!(!controls.is_empty(), "{id} has nothing to choose");
        let before = pixels(th, index, true, &trying(start, 9_000));
        let chosen = shell::shell_part_press(index, &start, 0, 2_000)
            .unwrap_or_else(|| panic!("{id} answers its first control"));
        let after = pixels(th, index, true, &trying(chosen, 9_000));
        assert_ne!(before, after, "{id} shows nothing of a choice");
        assert!(shell::shell_part_moving(index, &trying(chosen, 2_050)));
        assert!(!shell::shell_part_moving(index, &trying(chosen, 9_000)));
        let back = shell::shell_part_press(index, &chosen, 0, 3_000).unwrap();
        let again = pixels(th, index, true, &trying(back, 9_000));
        assert_eq!(before, again, "{id} does not take its choice back");
    }
}

#[test]
fn a_graph_moves_on_only_while_its_record_says_work_goes_on() {
    // Long after a state came, only the running one may still move (its
    // ring turns while the work goes on); nothing moves with motion off.
    for (index, id) in graphs() {
        let part = shell::shell_parts_registered()[index];
        for state in part.states {
            let late = probe(*state, Some(30_000));
            if *state != State::Running {
                assert!(!shell::shell_part_moving(index, &late), "{id} in {state:?}");
            }
            assert!(!shell::shell_part_moving(index, &probe(*state, None)));
        }
    }
}

/// The sample of part `id` as it starts at `at_ms`.
fn start(id: &str, at_ms: u64) -> (usize, ShellPartsTryV1) {
    let index = index_of(id);
    (index, ShellPartsTryV1::start(index as u16, at_ms))
}

#[test]
fn a_folded_branch_of_the_tree_hides_its_rows_and_opens_again() {
    let (index, tried) = start("agent-tree", 1_000);
    assert_eq!(controls_of(index, &tried, 2_000).len(), 8);
    // The second row is parts-graphs, with two pieces under it.
    let folded = shell::shell_part_press(index, &tried, 1, 2_000).unwrap();
    assert_eq!(controls_of(index, &folded, 3_000).len(), 6);
    // Folding the root leaves only the root.
    let root = shell::shell_part_press(index, &tried, 0, 2_000).unwrap();
    assert_eq!(controls_of(index, &root, 3_000).len(), 1);
    let open = shell::shell_part_press(index, &root, 0, 3_000).unwrap();
    assert_eq!(controls_of(index, &open, 4_000).len(), 8);
    // The rows close up while they move, and are still after.
    assert!(shell::shell_part_moving(index, &trying(folded, 2_100)));
    assert!(!shell::shell_part_moving(index, &trying(folded, 3_000)));
}

#[test]
fn a_pressed_frame_of_the_flame_graph_takes_the_whole_width() {
    let (index, tried) = start("agent-flame-graph", 1_000);
    let before = controls_of(index, &tried, 2_000);
    // The third frame (from the boundary to health) is narrower than the
    // whole at first, and as wide as the first frame once pressed.
    assert!(before[2].w < before[0].w);
    let zoomed = shell::shell_part_press(index, &tried, 2, 2_000).unwrap();
    let after = controls_of(index, &zoomed, 4_000);
    let widest = after.iter().map(|c| c.w).max().unwrap();
    assert!(after.iter().filter(|c| c.w == widest).count() >= 2);
    assert!(
        after.len() < before.len(),
        "the waiting before the boundary leaves the view"
    );
}

#[test]
fn the_state_machine_switches_to_the_package_and_back() {
    let th = ShellThemeV1::MIDNIGHT;
    let (index, tried) = start("agent-state-machine", 1_000);
    let controls = controls_of(index, &tried, 2_000);
    assert_eq!(controls.len(), 8, "seven states and the switch");
    let swap = pixels(th, index, true, &trying(tried, 9_000));
    let package = shell::shell_part_press(index, &tried, 7, 2_000).unwrap();
    assert_ne!(swap, pixels(th, index, true, &trying(package, 9_000)));
    let back = shell::shell_part_press(index, &package, 7, 3_000).unwrap();
    assert_eq!(swap, pixels(th, index, true, &trying(back, 9_000)));
}

#[test]
fn a_chip_of_the_finder_narrows_the_results() {
    let (index, tried) = start("agent-finder", 1_000);
    assert_eq!(controls_of(index, &tried, 2_000).len(), 4 + 4);
    // 者: one result; 作業: two.
    let who = shell::shell_part_press(index, &tried, 1, 2_000).unwrap();
    assert_eq!(controls_of(index, &who, 3_000).len(), 4 + 1);
    let work = shell::shell_part_press(index, &who, 2, 3_000).unwrap();
    assert_eq!(controls_of(index, &work, 4_000).len(), 4 + 2);
    // Nothing found: only the chips.
    let failed = ShellPartsTryV1 {
        state: State::Failed,
        ..tried
    };
    assert_eq!(controls_of(index, &failed, 2_000).len(), 4);
}

#[test]
fn with_going_ahead_by_itself_stopped_the_delegated_work_cannot_be_picked() {
    let th = ShellThemeV1::MIDNIGHT;
    let index = index_of("delegate-board");
    let (w, h) = shell::shell_part_size(&th, index, false).unwrap();
    let r = ShellRect { x: 0, y: 0, w, h };
    assert!(shell::shell_part_controls(&th, index, r, &probe(State::Disabled, None)).is_empty());
    assert_eq!(
        shell::shell_part_controls(&th, index, r, &probe(State::Idle, None)).len(),
        5
    );
}

#[test]
fn the_baton_and_the_token_settle_before_their_samples_rest() {
    // The parts that move a mark on a spring when the record says the
    // work moved on stop moving within their play time.
    for id in ["handoff-relay", "agent-loop"] {
        let index = index_of(id);
        let part = shell::shell_parts_registered()[index];
        for state in [State::Running, State::Done, State::Failed] {
            if state == State::Running {
                continue;
            }
            assert!(
                shell::shell_part_moving(index, &probe(state, Some(100))),
                "{id} {state:?}"
            );
            assert!(
                !shell::shell_part_moving(index, &probe(state, Some(part.play_ms))),
                "{id} {state:?}"
            );
        }
    }
}

#[test]
fn every_graphs_part_chosen_draws_again_cell_by_cell_as_the_full_render() {
    super::group_draws_again_after_quick_presses(ShellPartGroupV1::Graphs);
}

// ---- previews for design review ------------------------------------------------------

/// Writes, for each part of the graphs group, a sheet of its states (at
/// rest and through their change) and of its sample to try as its controls
/// are pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored graphs_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts,
/// `KAGIROI_SHELL_PREVIEW_LOOKS=midnight,paper` to some looks.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn graphs_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let only: Option<Vec<String>> = std::env::var("KAGIROI_SHELL_PREVIEW_PARTS")
        .ok()
        .map(|list| list.split(',').map(str::to_string).collect());
    let looks: Option<Vec<String>> = std::env::var("KAGIROI_SHELL_PREVIEW_LOOKS")
        .ok()
        .map(|list| list.split(',').map(str::to_string).collect());
    for preset in ShellThemePresetV1::ALL {
        if let Some(looks) = &looks
            && !looks.iter().any(|l| l == preset.name())
        {
            continue;
        }
        let th = preset.theme();
        let ground: [u8; 3] = core::array::from_fn(|i| {
            (th.tile[i] as f32 + (th.card[i] as f32 - th.tile[i] as f32) * 0.55) as u8
        });
        for (index, id) in graphs() {
            if let Some(only) = &only
                && !only.iter().any(|o| o == id)
            {
                continue;
            }
            let part = shell::shell_parts_registered()[index];
            // Columns: at rest, then moments through the change.
            const MOMENTS: [u64; 6] = [40, 120, 220, 340, 600, 1_400];
            let (pw, ph) = shell::shell_part_size(&th, index, false).unwrap();
            let try_size = shell::shell_part_size(&th, index, true);
            let pad = 12;
            let cell_w = pw.max(try_size.map_or(0, |s| s.0)) + pad * 2;
            let mut rows: Vec<(i32, Vec<(bool, ShellPartProbeV1)>)> = Vec::new();
            for state in part.states {
                let mut row = vec![(false, probe(*state, None))];
                for t in MOMENTS {
                    row.push((false, probe(*state, Some(t))));
                }
                rows.push((ph, row));
            }
            if let Some((_, tph)) = try_size {
                let tried = ShellPartsTryV1::start(index as u16, 1_000);
                let controls = controls_of(index, &tried, 2_000).len();
                rows.push((tph, vec![(true, trying(tried, 0))]));
                for control in 0..controls.min(8) {
                    let at = 2_000;
                    let Some(now) = shell::shell_part_press(index, &tried, control as u8, at)
                    else {
                        break;
                    };
                    let mut row = vec![(true, trying(now, 0))];
                    for t in MOMENTS {
                        row.push((true, trying(now, at + t)));
                    }
                    rows.push((tph, row));
                }
            }
            let cols = 1 + MOMENTS.len();
            let w = (cell_w * cols as i32) as usize;
            let h = rows.iter().map(|(h, _)| h + pad * 2).sum::<i32>() as usize;
            let pack = |c: [u8; 3]| {
                0xFF00_0000 | (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2])
            };
            let mut buf = vec![pack(th.tile); w * h];
            let mut y = 0;
            for (rh, row) in &rows {
                for (col, (try_it, p)) in row.iter().enumerate() {
                    let (cw, ch) = shell::shell_part_size(&th, index, *try_it).unwrap();
                    let r = ShellRect {
                        x: col as i32 * cell_w + pad,
                        y: y + pad,
                        w: cw,
                        h: ch,
                    };
                    for yy in (r.y - 4).max(0)..(r.bottom() + 4).min(h as i32) {
                        for xx in (r.x - 4).max(0)..(r.right() + 4).min(w as i32) {
                            buf[yy as usize * w + xx as usize] = pack(ground);
                        }
                    }
                    shell::shell_part_draw(&mut buf, w, h, th, index, r, p, ground);
                }
                y += rh + pad * 2;
            }
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            for px in buf {
                out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
            std::fs::write(format!("{prefix}_{id}_{}.ppm", preset.name()), out)
                .expect("write preview");
        }
    }
}
