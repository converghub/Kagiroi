//! Host tests of the runs group's parts. Written by the runs group alone;
//! included by `shell_parts_tests.rs`, whose helpers (`index_of`, `probe`,
//! `trying`, `viewing_parts`, `choosing`) they may use. The checks every
//! part passes (inside its rectangle, still at rest, its controls inside
//! it, the table in `PARTS.md`) run there for every registered part; here go
//! the checks of what one part does.

use super::super::shell::{
    self, ShellPartGroupV1, ShellPartProbeV1, ShellPartStateV1 as State, ShellPartsTryV1,
    ShellRect, ShellThemePresetV1,
};
use super::{index_of, probe, trying};

#[test]
fn an_approved_change_goes_in_can_be_taken_back_and_put_in_again() {
    let index = index_of("approval-card");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let going = shell::shell_part_press(index, &start, 0, 1_000).unwrap();
    assert_eq!(
        shell::shell_part_try_state(index, &going, 2_000),
        Some(State::Running)
    );
    assert_eq!(
        shell::shell_part_try_state(index, &going, 2_600),
        Some(State::Done)
    );
    let back = shell::shell_part_press(index, &going, 0, 3_000).unwrap();
    assert_eq!((back.state, back.value), (State::Running, 1));
    assert_eq!(
        shell::shell_part_try_state(index, &back, 4_600),
        Some(State::Done)
    );
    let again = shell::shell_part_press(index, &back, 0, 5_000).unwrap();
    assert_eq!((again.state, again.value), (State::Running, 0));
    // Left alone, it goes and can be brought back.
    let left = shell::shell_part_press(index, &start, 1, 1_000).unwrap();
    assert_eq!(left.value, 2);
    let brought = shell::shell_part_press(index, &left, 0, 2_000).unwrap();
    assert_eq!((brought.state, brought.value), (State::Idle, 0));
}

#[test]
fn a_tool_call_line_opens_and_closes_when_pressed() {
    let index = index_of("tool-call-card");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let open = shell::shell_part_press(index, &start, 1, 6_000).unwrap();
    assert_eq!(open.value, 2);
    assert!(shell::shell_part_moving(index, &trying(open, 6_100)));
    let closed = shell::shell_part_press(index, &open, 1, 7_000).unwrap();
    assert_eq!(closed.value, 0);
}

#[test]
fn the_band_of_the_generation_carries_on_from_where_it_is_when_picked_again() {
    let index = index_of("agent-checkpoints");
    let start = ShellPartsTryV1::start(index as u16, 0);
    // To the fourth row, then back to the second on the way.
    let first = shell::shell_part_press(index, &start, 2, 1_000).unwrap();
    assert_eq!(first.value, 3);
    let spring = first.spring();
    let params = shell::SHELL_PARTS_SPRING;
    let mid = spring.position(params, 1_090);
    assert!(mid > 0.5 && mid < 3.0, "on its way: {mid}");
    let control = 1; // the second row's button while the fourth is in effect
    let second = shell::shell_part_press(index, &first, control, 1_090).unwrap();
    assert_eq!(second.value, 1);
    let picked = second.spring();
    // It carries on from where it stood, at the speed it had: no jump.
    assert!((picked.position(params, 1_090) - mid).abs() < 0.01);
    assert!((picked.state(params, 1_090).1 - spring.state(params, 1_090).1).abs() < 0.05);
    assert!(shell::shell_part_moving(index, &trying(second, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(second, 6_000)));
}

// ---- the parts the runs group added ------------------------------------------------

/// Presses `control` of part `id`'s sample as `tried` left it, at `at_ms`.
fn pressed(id: &str, tried: &ShellPartsTryV1, control: u8, at_ms: u64) -> ShellPartsTryV1 {
    shell::shell_part_press(index_of(id), tried, control, at_ms)
        .unwrap_or_else(|| panic!("{id}: control {control} does nothing at {at_ms}"))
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

/// How many controls part `id`'s sample offers as `tried` left it.
fn controls_at(id: &str, tried: ShellPartsTryV1, at_ms: u64) -> usize {
    let th = ShellThemePresetV1::Midnight.theme();
    let index = index_of(id);
    let (w, h) = shell::shell_part_size(&th, index, true).unwrap();
    shell::shell_part_controls(
        &th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        &trying(tried, at_ms),
    )
    .len()
}

#[test]
fn a_change_passed_at_the_persons_gate_is_swapped_in_and_one_left_stays_out() {
    let id = "approval-gates";
    let going = pressed(id, &start(id), 0, 1_000);
    assert_eq!(state_at(id, &going, 1_500), State::Running);
    assert!(moving_at(id, going, 1_500), "the swap's ring turns");
    assert_eq!(state_at(id, &going, 2_600), State::Done);
    assert!(!moving_at(id, going, 9_000));
    let left = pressed(id, &start(id), 1, 1_000);
    assert_eq!((left.state, left.value), (State::Idle, 1));
    let again = pressed(id, &left, 0, 2_000);
    assert_eq!(again.value, 0, "left, it can start over");
}

#[test]
fn a_permission_is_given_once_or_for_the_run_or_refused_and_can_be_taken_back() {
    let id = "permission-request";
    let once = pressed(id, &start(id), 0, 1_000);
    assert_eq!(
        (state_at(id, &once, 1_200), once.value),
        (State::Running, 0)
    );
    assert_eq!(state_at(id, &once, 2_400), State::Done);
    let run = pressed(id, &start(id), 1, 1_000);
    assert_eq!(run.value, 1);
    let no = pressed(id, &start(id), 2, 1_000);
    assert_eq!((no.state, no.value), (State::Failed, 2));
    let back = pressed(id, &no, 0, 2_000);
    assert_eq!(back.state, State::Idle, "the answer is taken back");
}

#[test]
fn the_dial_starts_with_the_range_goes_back_to_asking_and_never_widens() {
    let id = "autonomy-dial";
    let s = start(id);
    // Two stops only: asking every time, and the set range.
    assert_eq!(controls_at(id, s, 0), 2);
    // It starts with the range: choosing it again does nothing.
    assert!(shell::shell_part_press(index_of(id), &s, 1, 1_000).is_none());
    let ask = pressed(id, &s, 0, 1_000);
    assert_eq!((ask.value, ask.state), (0, State::Done));
    assert!(moving_at(id, ask, 1_100));
    assert!(!moving_at(id, ask, 8_000));
    // Chosen again on its way, it carries on from where it is.
    let back = pressed(id, &ask, 1, 1_080);
    let params = shell::SHELL_PARTS_SPRING;
    let (a, b) = (ask.spring(), back.spring());
    assert!((a.position(params, 1_080) - b.position(params, 1_080)).abs() < 0.01);
    assert_eq!(back.value, 1);
    assert!(shell::shell_part_press(index_of(id), &back, 2, 1_200).is_none());
}

#[test]
fn a_run_pauses_with_its_clock_standing_goes_on_and_ends_by_itself() {
    let id = "run-controls";
    let going = pressed(id, &start(id), 0, 1_000);
    assert_eq!(state_at(id, &going, 1_500), State::Running);
    assert!(moving_at(id, going, 1_500));
    let paused = pressed(id, &going, 0, 2_000);
    assert!(!moving_at(id, paused, 4_000), "paused, nothing turns");
    let on = pressed(id, &paused, 0, 5_000);
    assert_eq!(state_at(id, &on, 5_100), State::Running);
    // It had run 1 s; the run takes 5.5 s in all.
    assert_eq!(state_at(id, &on, 9_400), State::Running);
    assert_eq!(state_at(id, &on, 9_600), State::Done);
    let stopped = pressed(id, &going, 1, 2_000);
    assert_eq!(stopped.state, State::Failed);
}

#[test]
fn the_runs_way_moves_stop_by_stop_and_rests_at_its_end() {
    let id = "run-transit";
    let s = start(id);
    assert!(moving_at(id, s, 1_500));
    assert!(moving_at(id, s, 5_000));
    assert!(!moving_at(id, s, 9_000), "at the end it rests");
}

#[test]
fn picking_a_block_of_the_window_says_what_it_was() {
    let id = "run-window";
    let first = pressed(id, &start(id), 0, 1_000);
    assert_eq!((first.was, first.value), (2, 0));
    assert!(moving_at(id, first, 1_100));
    assert!(!moving_at(id, first, 3_000));
}

#[test]
fn rows_at_work_turn_until_they_end_leave_and_can_be_stopped() {
    let id = "running-now";
    let s = start(id);
    assert_eq!(controls_at(id, s, 100), 3, "a stop button a row at work");
    assert!(moving_at(id, s, 1_000));
    let stopped = pressed(id, &s, 0, 500);
    assert_eq!(stopped.value & 1, 1);
    assert_eq!(controls_at(id, stopped, 600), 2);
    assert!(!moving_at(id, s, 12_000), "all ended and gone, it rests");
}

#[test]
fn a_planned_run_switches_off_and_one_started_at_once_runs_and_ends() {
    let id = "scheduled-runs";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 8);
    let off = pressed(id, &s, 0, 1_000);
    assert_eq!(off.value & 1, 1);
    let now = pressed(id, &s, 1, 1_000);
    assert_eq!(now.value >> 4 & 1, 1);
    assert_eq!(
        controls_at(id, now, 1_200),
        7,
        "its 今すぐ gives way to the ring"
    );
    assert!(moving_at(id, now, 1_200));
    assert!(!moving_at(id, now, 6_000));
}

#[test]
fn the_kinds_of_calls_filter_the_lines_and_one_picked_again_does_nothing() {
    let id = "tool-activity";
    let s = start(id);
    assert!(moving_at(id, s, 300), "the newest call runs");
    let reads = pressed(id, &s, 1, 3_000);
    assert_eq!(reads.value, 1);
    assert!(shell::shell_part_press(index_of(id), &reads, 1, 3_500).is_none());
    assert!(!moving_at(id, reads, 6_000));
}

#[test]
fn a_column_of_the_access_map_and_a_tool_of_the_network_are_picked_and_let_go() {
    for id in ["tool-access-map", "tool-calls-network"] {
        let picked = pressed(id, &start(id), 2, 1_000);
        assert_eq!(picked.value, 3, "{id}");
        assert!(moving_at(id, picked, 1_100), "{id}");
        let again = pressed(id, &picked, 2, 2_000);
        assert_eq!(again.value, 0, "{id}");
    }
}

#[test]
fn the_log_takes_in_its_newest_entry_and_filters_by_who() {
    let id = "agent-activity-log";
    let s = start(id);
    assert!(moving_at(id, s, 100));
    assert!(!moving_at(id, s, 5_000));
    let host = pressed(id, &s, 2, 3_000);
    assert_eq!(host.value, 2);
}

#[test]
fn a_request_crosses_to_the_host_and_its_answer_comes_back() {
    let id = "agent-handoff";
    let sent = pressed(id, &start(id), 0, 1_000);
    assert_eq!(state_at(id, &sent, 1_500), State::Running);
    assert_eq!(state_at(id, &sent, 2_800), State::Done);
    assert!(moving_at(id, sent, 2_900), "the answer crosses back");
    assert!(!moving_at(id, sent, 8_000));
    let over = pressed(id, &sent, 0, 9_000);
    assert_eq!(state_at(id, &over, 9_100), State::Idle);
}

#[test]
fn a_message_opened_is_read_and_closes_again() {
    let id = "agent-inbox";
    let open = pressed(id, &start(id), 1, 1_000);
    assert_eq!(open.value & 0x7, 2);
    assert_eq!(open.value >> 4 & 0b10, 0b10, "read");
    let closed = pressed(id, &open, 1, 2_000);
    assert_eq!(closed.value & 0x7, 0);
    assert_eq!(closed.value >> 4 & 0b10, 0b10, "still read");
}

#[test]
fn work_put_first_slides_into_place_and_the_first_starts() {
    let id = "agent-queue";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 4);
    let first = pressed(id, &s, 2, 1_000);
    assert_eq!(first.value & 0b11, 2, "the third is first");
    assert!(moving_at(id, first, 1_100));
    assert!(!moving_at(id, first, 6_000));
    let started = pressed(id, &first, 0, 7_000);
    assert_eq!(controls_at(id, started, 7_100), 3);
}

#[test]
fn a_section_of_the_recap_opens_and_the_open_one_closes() {
    let id = "agent-recap";
    let s = start(id);
    let second = pressed(id, &s, 1, 1_000);
    assert_eq!((second.was, second.value), (1, 2));
    let closed = pressed(id, &second, 1, 2_000);
    assert_eq!(closed.value, 0);
    // What went in by itself is taken back from the open first section.
    assert_eq!(controls_at(id, s, 0), 4, "three sections and 戻す");
    let back = pressed(id, &s, 3, 1_000);
    assert_eq!(back.value & 0x10, 0x10);
    assert_eq!(controls_at(id, back, 2_000), 3, "taken back, 戻す goes");
}

#[test]
fn the_trail_grows_a_step_at_a_time_and_a_step_is_picked() {
    let id = "agent-trail";
    let s = start(id);
    assert_eq!(controls_at(id, s, 100), 1);
    assert_eq!(controls_at(id, s, 1_000), 3);
    assert_eq!(controls_at(id, s, 4_000), 6);
    assert!(!moving_at(id, s, 6_000));
    let picked = pressed(id, &s, 4, 5_000);
    assert_eq!(picked.value, 5);
}

#[test]
fn words_picked_for_a_run_are_sent_and_arrive() {
    let id = "agent-steering";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 3, "nothing to send yet");
    let picked = pressed(id, &s, 0, 1_000);
    assert_eq!(picked.value & 0b11, 1);
    assert_eq!(controls_at(id, picked, 1_100), 4);
    let sent = pressed(id, &picked, 3, 2_000);
    assert_eq!((sent.value & 0b11, sent.value >> 2 & 0b11), (0, 1));
    assert!(shell::shell_part_press(index_of(id), &sent, 3, 2_100).is_none());
}

#[test]
fn the_monitor_takes_in_samples_and_a_tile_is_picked() {
    let id = "agent-monitor";
    let s = start(id);
    assert!(moving_at(id, s, 1_500));
    let tile = pressed(id, &s, 2, 2_000);
    assert_eq!(
        (tile.value, tile.at_ms),
        (3, 0),
        "the samples keep their clock"
    );
}

#[test]
fn another_way_is_chosen_on_a_spring_and_the_choice_goes_on() {
    let id = "decision-card";
    let s = start(id);
    let other = pressed(id, &s, 3, 1_000);
    assert_eq!(other.value, 2);
    assert!(moving_at(id, other, 1_100));
    let going = pressed(id, &other, 0, 3_000);
    assert_eq!(state_at(id, &going, 3_500), State::Running);
    assert_eq!(state_at(id, &going, 4_300), State::Done);
    assert_eq!(controls_at(id, going, 4_300), 1, "only starting over");
}

#[test]
fn a_decision_answered_leaves_the_inbox_and_can_be_taken_back() {
    let id = "decision-inbox";
    let s = start(id);
    assert_eq!(controls_at(id, s, 0), 3);
    let open = pressed(id, &s, 0, 1_000);
    assert_eq!(controls_at(id, open, 1_500), 5, "the rows and two answers");
    let yes = pressed(id, &open, 3, 2_000);
    assert_eq!(yes.value >> 2 & 1, 1, "answered");
    assert_eq!(controls_at(id, yes, 2_500), 3, "two rows and the undo");
    let back = pressed(id, &yes, 2, 3_000);
    assert_eq!(back.value >> 2 & 1, 0, "taken back");
}

#[test]
fn changes_picked_go_in_together_and_can_be_undone() {
    let id = "review-center";
    let s = start(id);
    let a = pressed(id, &s, 3, 1_000);
    let both = pressed(id, &a, 4, 1_200);
    assert_eq!(both.value >> 2 & 0b11, 0b11);
    // The tabs, two picks and the two answers.
    assert_eq!(controls_at(id, both, 1_300), 7);
    let going = pressed(id, &both, 5, 2_000);
    assert_eq!(state_at(id, &going, 2_500), State::Running);
    assert_eq!(state_at(id, &going, 3_500), State::Done);
    let n = controls_at(id, going, 3_600);
    let back = pressed(id, &going, (n - 1) as u8, 4_000);
    assert_eq!(back.value >> 4 & 0b11, 0, "undone");
}

// ---- previews for design review ------------------------------------------------------

/// Writes, for each part of the runs group, a sheet of its states (at rest
/// and through their change) and of its sample to try, left alone and
/// after each control is pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored runs_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts and
/// `KAGIROI_SHELL_PREVIEW_LOOKS=midnight,paper` to some looks.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn runs_preview_dump() {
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
            if part.group != ShellPartGroupV1::Runs {
                continue;
            }
            if parts_only
                .as_ref()
                .is_some_and(|ids| !ids.iter().any(|id| id == part.id))
            {
                continue;
            }
            // Columns: at rest, then moments through the change.
            const MOMENTS: [u64; 6] = [40, 120, 220, 340, 600, 1_400];
            const LATER: [u64; 7] = [0, 300, 800, 1_400, 2_200, 3_400, 6_000];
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
                // Left alone: as it starts and as time goes on.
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
                        for t in [60, 160, 320, 700, 1_600, 3_000] {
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
