//! Host tests of the decisions group's parts. Written by the decisions group alone;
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

fn pressed(id: &str, tried: &ShellPartsTryV1, control: u8, at_ms: u64) -> ShellPartsTryV1 {
    shell::shell_part_press(index_of(id), tried, control, at_ms)
        .unwrap_or_else(|| panic!("{id}: control {control} does nothing"))
}

fn start(id: &str) -> ShellPartsTryV1 {
    ShellPartsTryV1::start(index_of(id) as u16, 0)
}

fn state_at(id: &str, tried: &ShellPartsTryV1, at_ms: u64) -> State {
    shell::shell_part_try_state(index_of(id), tried, at_ms).unwrap()
}

fn moving_at(id: &str, tried: ShellPartsTryV1, at_ms: u64) -> bool {
    shell::shell_part_moving(index_of(id), &trying(tried, at_ms))
}

fn controls_at(id: &str, tried: ShellPartsTryV1, at_ms: u64) -> usize {
    let th = ShellThemeV1::MIDNIGHT;
    let index = index_of(id);
    let (w, h) = shell::shell_part_size(&th, index, true).unwrap();
    let r = ShellRect { x: 0, y: 0, w, h };
    shell::shell_part_controls(&th, index, r, &trying(tried, at_ms)).len()
}

/// The pixels part `id` draws in `look` at `probe`, on the tile.
fn pixels(id: &str, preset: ShellThemePresetV1, try_it: bool, p: &ShellPartProbeV1) -> Vec<u32> {
    let th = preset.theme();
    let index = index_of(id);
    let (w, h) = shell::shell_part_size(&th, index, try_it).unwrap();
    let mut buf = vec![0xFF00_0000; (w * h) as usize];
    let r = ShellRect { x: 0, y: 0, w, h };
    shell::shell_part_draw(&mut buf, w as usize, h as usize, th, index, r, p, th.tile);
    buf
}

/// Every part of the group is made, and keeps its cells low: the parts
/// view moves through every part of every group in one list.
#[test]
fn the_decisions_parts_are_done_and_low() {
    let th = ShellThemeV1::MIDNIGHT;
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != ShellPartGroupV1::Decisions {
            continue;
        }
        let (w, h) = shell::shell_part_size(&th, index, false).unwrap();
        assert!(w <= 380 && h <= 150, "{} is {w}x{h}", part.id);
        assert!(part.states.len() <= 6, "{} has a cell a state", part.id);
    }
}

#[test]
fn a_diff_folds_the_lines_taken_out_when_it_goes_in_and_unfolds_back() {
    let id = "inline-diff";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 1);
    let shown = pressed(id, &s, 0, 1_000);
    assert_eq!(shown.value, 1);
    assert!(moving_at(id, shown, 1_100), "the lines fold");
    assert!(!moving_at(id, shown, 3_000), "and rest");
    let back = pressed(id, &shown, 0, 3_000);
    assert_eq!(back.value, 0);
    // The file after the change differs from the change, and the change
    // shown again is as it was.
    let preset = ShellThemePresetV1::Midnight;
    let before = pixels(id, preset, true, &trying(s, 0));
    let after = pixels(id, preset, true, &trying(shown, 0));
    let again = pixels(id, preset, true, &trying(back, 0));
    assert_ne!(before, after);
    assert_eq!(before, again);
    // In its states: gone in, the lines folded; taken back, others folded.
    let done = pixels(id, preset, false, &probe(State::Done, None));
    let failed = pixels(id, preset, false, &probe(State::Failed, None));
    assert_ne!(done, failed);
}

#[test]
fn a_change_of_the_timeline_is_picked_on_a_spring_and_rests() {
    let id = "diff-timeline";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 5);
    let first = pressed(id, &s, 0, 1_000);
    assert_eq!(first.value, 1);
    assert!(moving_at(id, first, 1_050), "the band moves");
    assert!(!moving_at(id, first, 5_000), "and comes to rest");
    // The candidate is picked to begin with: picking it again does nothing.
    assert!(shell::shell_part_press(index_of(id), &s, 4, 1_000).is_none());
}

#[test]
fn a_table_shows_the_other_decision_and_a_way_is_picked() {
    let id = "decision-table";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 5, "two tabs and three ways");
    let other = pressed(id, &s, 1, 1_000);
    assert_eq!(other.value / 4, 1, "the second table");
    let way = pressed(id, &other, 3, 2_000);
    assert_eq!(way.value, 4 + 2, "its second way");
    assert!(moving_at(id, way, 2_050));
    assert!(!moving_at(id, way, 6_000));
}

#[test]
fn a_flow_refuses_testing_before_making_and_lets_testing_and_comparing_swap() {
    let id = "flow-builder";
    let s = start(id);
    assert_eq!(
        controls_at(id, s, 0),
        6,
        "the steps; no move until one is picked"
    );
    // Pick 検査 (the fourth step) and move it earlier: before 作る, refused.
    let picked = pressed(id, &s, 3, 1_000);
    assert_eq!(
        controls_at(id, picked, 1_100),
        8,
        "the steps and the two moves"
    );
    let refused = pressed(id, &picked, 6, 2_000);
    assert_eq!(refused.value / 16, picked.value / 16, "the order stays");
    assert_eq!(refused.value / 8 % 2, 1, "refused");
    // Moved later instead: after 比べる, allowed.
    let later = pressed(id, &picked, 7, 3_000);
    assert_ne!(later.value / 16, picked.value / 16, "the order changed");
    assert_eq!(later.value / 8 % 2, 0);
    assert!(moving_at(id, later, 3_100), "the steps slide");
    assert!(!moving_at(id, later, 6_000));
}

#[test]
fn a_value_taken_out_steps_from_unchecked_to_matches_to_does_not() {
    let id = "extraction-review";
    let s = start(id);
    let once = pressed(id, &s, 2, 1_000);
    assert_eq!(once.value >> 4 & 0b11, 1, "matches");
    let twice = pressed(id, &once, 2, 2_000);
    assert_eq!(twice.value >> 4 & 0b11, 2, "does not match");
    let thrice = pressed(id, &twice, 2, 3_000);
    assert_eq!(thrice.value, 0, "unchecked again");
}

#[test]
fn work_started_in_a_sample_ends_by_itself_as_the_record_went() {
    // The trial of the new version is taken back; the measuring and the
    // lane's check end well.
    for (id, end) in [
        ("fallback-chain", State::Failed),
        ("experiment-card", State::Done),
        ("project-card", State::Done),
    ] {
        let s = start(id);
        let going = pressed(id, &s, 0, 1_000);
        assert_eq!(state_at(id, &going, 1_100), State::Running, "{id}");
        assert_eq!(
            controls_at(id, going, 1_100),
            0,
            "{id}: nothing to press while it works"
        );
        assert_eq!(state_at(id, &going, 4_000), end, "{id}");
        assert!(!moving_at(id, going, 9_000), "{id} rests");
    }
}

#[test]
fn the_tree_is_traced_row_by_row_until_the_cause() {
    let id = "root-cause-tree";
    let mut tried = start(id);
    let mut at = 1_000;
    while controls_at(id, tried, at) == 1 {
        tried = pressed(id, &tried, 0, at);
        at += 1_000;
    }
    assert_eq!(tried.value, 5, "all six rows, the cause last");
}

#[test]
fn a_locked_operation_is_not_offered_to_change() {
    let id = "integration-settings";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 3, "two of five are locked");
    let changed = pressed(id, &s, 2, 1_000);
    assert_ne!(changed.value, 0);
    assert!(moving_at(id, changed, 1_050), "the mark slides");
}

#[test]
fn the_net_fires_its_moves_in_order_and_starts_over() {
    let id = "petri-net";
    let mut tried = start(id);
    for k in 1..=4u16 {
        tried = pressed(id, &tried, 0, u64::from(k) * 1_000);
        assert_eq!(tried.value, k);
    }
    let again = pressed(id, &tried, 0, 9_000);
    assert_eq!(again.value, 0);
}

#[test]
fn every_decisions_part_shows_something_different_in_each_of_its_states() {
    for part in shell::shell_parts_registered()
        .iter()
        .filter(|p| p.group == ShellPartGroupV1::Decisions)
    {
        let looks: Vec<Vec<u32>> = part
            .states
            .iter()
            .map(|s| pixels(part.id, ShellThemePresetV1::Paper, false, &probe(*s, None)))
            .collect();
        for (i, a) in looks.iter().enumerate() {
            for (j, b) in looks.iter().enumerate().skip(i + 1) {
                assert_ne!(
                    a, b,
                    "{}: {:?} and {:?} look the same",
                    part.id, part.states[i], part.states[j]
                );
            }
        }
    }
}

// ---- previews for design review ------------------------------------------------------

/// Writes, for each part of the decisions group, a sheet of its states (at
/// rest and through their change) and of its sample to try, left alone and
/// after each control is pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored decisions_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts and
/// `KAGIROI_SHELL_PREVIEW_LOOKS=midnight,paper` to some looks.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn decisions_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let only = |var: &str| -> Option<Vec<String>> {
        std::env::var(var)
            .ok()
            .map(|list| list.split(',').map(str::to_string).collect())
    };
    let parts_only = only("KAGIROI_SHELL_PREVIEW_PARTS");
    let looks_only = only("KAGIROI_SHELL_PREVIEW_LOOKS");
    let parts = shell::shell_parts_registered();
    for preset in ShellThemePresetV1::ALL {
        if looks_only
            .as_ref()
            .is_some_and(|looks| !looks.iter().any(|l| l == preset.name()))
        {
            continue;
        }
        let th = preset.theme();
        let ground: [u8; 3] = core::array::from_fn(|i| {
            (th.tile[i] as f32 + (th.card[i] as f32 - th.tile[i] as f32) * 0.55) as u8
        });
        for (index, part) in parts.iter().enumerate() {
            if part.group != ShellPartGroupV1::Decisions {
                continue;
            }
            if parts_only
                .as_ref()
                .is_some_and(|ids| !ids.iter().any(|id| id == part.id))
            {
                continue;
            }
            // Columns: at rest, then moments through the change.
            const MOMENTS: [u64; 5] = [60, 160, 300, 600, 1_400];
            const LATER: [u64; 6] = [0, 300, 800, 1_600, 3_000, 6_000];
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
            if let Some((tw, tph)) = try_size {
                let start = ShellPartsTryV1::start(index as u16, 1_000);
                let mut row = vec![(true, trying(start, 0))];
                for t in LATER[1..].iter() {
                    row.push((true, trying(start, 1_000 + t)));
                }
                rows.push((tph, row));
                let r = ShellRect {
                    x: 0,
                    y: 0,
                    w: tw,
                    h: tph,
                };
                for control in 0..8u8 {
                    let mut now = start;
                    for press in 0..2u64 {
                        let at = 2_000 + press * 4_000;
                        let count =
                            shell::shell_part_controls(&th, index, r, &trying(now, at)).len();
                        if usize::from(control) >= count {
                            break;
                        }
                        let Some(next) = shell::shell_part_press(index, &now, control, at) else {
                            break;
                        };
                        now = next;
                        let mut row = vec![(true, trying(now, 0))];
                        for t in [60, 160, 320, 700, 1_600] {
                            row.push((true, trying(now, at + t)));
                        }
                        rows.push((tph, row));
                    }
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
                    for yy in (r.y - 4).max(0)..(r.y + ch + 4).min(h as i32) {
                        for xx in (r.x - 4).max(0)..(r.x + cw + 4).min(w as i32) {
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
            std::fs::write(format!("{prefix}_{}_{}.ppm", part.id, preset.name()), out)
                .expect("write preview");
        }
    }
}
