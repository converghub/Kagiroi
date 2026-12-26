//! Host tests of the overlay group's parts. Written by the overlay group alone;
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

/// The sample of part `index` as it starts at `at_ms`.
fn start(index: usize, at_ms: u64) -> ShellPartsTryV1 {
    ShellPartsTryV1::start(index as u16, at_ms)
}

/// `tried` after pressing `control` at `at_ms`; the press must do something.
fn pressed(index: usize, tried: ShellPartsTryV1, control: u8, at_ms: u64) -> ShellPartsTryV1 {
    shell::shell_part_press(index, &tried, control, at_ms)
        .unwrap_or_else(|| panic!("control {control} of part {index} does nothing at {at_ms}"))
}

/// The controls of `tried` at `at_ms`, laid out at the sample's own size.
fn controls_at(index: usize, tried: ShellPartsTryV1, at_ms: u64) -> Vec<ShellRect> {
    let th = ShellThemeV1::MIDNIGHT;
    let (w, h) = shell::shell_part_size(&th, index, true).expect("a sample to try");
    shell::shell_part_controls(
        &th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        &trying(tried, at_ms),
    )
}

/// The pixels of part `index` drawn as `probe` asks, at the sample's or a
/// state's size.
fn pixels(index: usize, try_it: bool, probe: &ShellPartProbeV1) -> Vec<u32> {
    let th = ShellThemeV1::MIDNIGHT;
    let (w, h) = shell::shell_part_size(&th, index, try_it).unwrap();
    let mut buf = vec![0xFF00_0000; (w * h) as usize];
    shell::shell_part_draw(
        &mut buf,
        w as usize,
        h as usize,
        th,
        index,
        ShellRect { x: 0, y: 0, w, h },
        probe,
        th.tile,
    );
    buf
}

#[test]
fn the_steps_run_through_at_the_pace_of_their_work_and_end() {
    let index = index_of("progress-tracker");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let going = shell::shell_part_press(index, &start, 0, 1_000).unwrap();
    assert_eq!(
        shell::shell_part_try_state(index, &going, 3_000),
        Some(State::Running)
    );
    assert_eq!(
        shell::shell_part_try_state(index, &going, 4_200),
        Some(State::Done)
    );
    let again = shell::shell_part_press(index, &going, 0, 5_000).unwrap();
    assert_eq!(again.state, State::Idle);
}

#[test]
fn a_popover_opens_changes_its_value_and_turns_back_from_where_it_is() {
    let index = index_of("popover");
    let shut = start(index, 0);
    assert_eq!(controls_at(index, shut, 0).len(), 2, "two buttons open it");
    let open = pressed(index, shut, 0, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &open, 1_100),
        Some(State::Running)
    );
    assert!(shell::shell_part_moving(index, &trying(open, 1_100)));
    assert!(!shell::shell_part_moving(index, &trying(open, 3_000)));
    // Open: smaller, larger, Esc and the press beside it.
    assert_eq!(controls_at(index, open, 3_000).len(), 4);
    // Larger: the value changes and its digits roll.
    let larger = pressed(index, open, 1, 3_000);
    assert_ne!(larger.value, open.value);
    assert!(shell::shell_part_moving(index, &trying(larger, 3_100)));
    // Shut on its way open: it goes back from where it stands, without a
    // jump.
    let opening = pressed(index, shut, 0, 10_000);
    let shutting = pressed(index, opening, 3, 10_090);
    let params = shell::SHELL_PARTS_SPRING;
    let (was, _) = opening.spring().state(params, 10_090);
    let (now, _) = shutting.spring().state(params, 10_090);
    assert!(was > 0.2 && was < 1.2, "on its way: {was}");
    assert!((was - now).abs() < 0.01, "from where it stands");
    assert_eq!(
        shell::shell_part_try_state(index, &shutting, 10_100),
        Some(State::Idle)
    );
    // Esc shuts it too; then the buttons open it again.
    let esc = pressed(index, open, 2, 4_000);
    assert_eq!(controls_at(index, esc, 6_000).len(), 2);
    // The second setting has no room under it: its surface opens above,
    // so its buttons stand above the button that opened it.
    let below = controls_at(index, open, 3_000);
    let other = pressed(index, shut, 1, 1_000);
    let above = controls_at(index, other, 3_000);
    let anchors = controls_at(index, shut, 0);
    assert!(below[0].y > anchors[0].bottom(), "the first opens below");
    assert!(above[0].bottom() < anchors[1].y, "the second opens above");
}

/// The state the sample of `index` shows at `at_ms`.
fn state_at(index: usize, tried: ShellPartsTryV1, at_ms: u64) -> State {
    shell::shell_part_try_state(index, &tried, at_ms).unwrap()
}

#[test]
fn a_menu_opens_steps_past_what_cannot_be_chosen_and_shuts_with_what_came_of_it() {
    let index = index_of("dropdown-menu");
    let open = pressed(index, start(index, 0), 0, 1_000);
    assert_eq!(state_at(index, open, 1_100), State::Running);
    // Open: three rows that can be chosen, four keys and the press beside.
    assert_eq!(controls_at(index, open, 2_000).len(), 8);
    // Down from the first row passes the one that cannot be chosen.
    let down = pressed(index, open, 4, 2_000);
    assert!(
        shell::shell_part_moving(index, &trying(down, 2_050)),
        "the wash slides"
    );
    let chosen = pressed(index, down, 5, 3_000);
    assert_eq!(state_at(index, chosen, 3_500), State::Done);
    assert!(!shell::shell_part_moving(index, &trying(chosen, 6_000)));
    // Shut, only the button opens it again.
    assert_eq!(controls_at(index, chosen, 6_000).len(), 1);
    // Taking the package away is refused, with what stands in the way.
    let again = pressed(index, chosen, 0, 7_000);
    let last = pressed(index, again, 2, 8_000);
    assert_eq!(state_at(index, last, 8_500), State::Failed);
    // Esc on its way open sends it back from where it is.
    let opening = pressed(index, start(index, 0), 0, 10_000);
    let esc = pressed(index, opening, 6, 10_080);
    let params = shell::SHELL_PARTS_SPRING;
    let (was, _) = opening.spring().state(params, 10_080);
    let (now, _) = esc.spring().state(params, 10_080);
    assert!((was - now).abs() < 0.01 && was > 0.1 && was < 1.2);
}

#[test]
fn a_menu_opened_at_the_pointer_opens_toward_the_room_there() {
    let index = index_of("context-menu");
    let shut = start(index, 0);
    let targets = controls_at(index, shut, 0);
    assert_eq!(targets.len(), 3, "two tabs and the chosen text");
    // The memo's tab by the right edge: the menu opens to its left.
    let memo = pressed(index, shut, 1, 1_000);
    let rows = controls_at(index, memo, 2_000);
    assert!(rows[0].right() <= targets[1].x + targets[1].w * 2 / 3 + 1);
    // The chosen text low in the window: the menu opens above it.
    let text = pressed(index, shut, 2, 1_000);
    let rows = controls_at(index, text, 2_000);
    assert!(
        rows[0].bottom() <= targets[2].bottom() + 4,
        "{rows:?} {targets:?}"
    );
    // Pasting can be chosen once something was copied.
    let copied = pressed(index, text, 0, 3_000);
    let reopened = pressed(index, copied, 2, 5_000);
    assert_eq!(
        controls_at(index, reopened, 6_000).len(),
        controls_at(index, text, 2_000).len() + 1
    );
}

#[test]
fn a_question_comes_up_goes_ahead_with_its_work_and_goes_back_down() {
    let index = index_of("dialog");
    let open = pressed(index, start(index, 0), 0, 1_000);
    assert_eq!(
        controls_at(index, open, 2_000).len(),
        4,
        "two answers, Esc, beside it"
    );
    let ahead = pressed(index, open, 1, 2_000);
    assert_eq!(state_at(index, ahead, 2_500), State::Running);
    assert!(
        controls_at(index, ahead, 2_500).is_empty(),
        "nothing to press while at work"
    );
    assert_eq!(state_at(index, ahead, 3_200), State::Done);
    // Beside it: it goes back without going ahead.
    let beside = pressed(index, open, 3, 2_000);
    assert_eq!(state_at(index, beside, 2_100), State::Idle);
}

#[test]
fn notices_stack_three_deep_fold_away_and_run_out() {
    let index = index_of("toaster");
    let mut tried = start(index, 0);
    for k in 0..4u64 {
        tried = pressed(index, tried, 0, 1_000 + k * 300);
    }
    // The front card has its buttons; "あとで" folds it.
    assert_eq!(controls_at(index, tried, 2_500).len(), 4);
    let later = pressed(index, tried, 3, 2_500);
    assert!(shell::shell_part_moving(index, &trying(later, 2_600)));
    // Every line runs out, and then nothing moves.
    assert!(!shell::shell_part_moving(index, &trying(later, 9_000)));
    assert_eq!(
        controls_at(index, later, 9_000).len(),
        1,
        "only the button that sends"
    );
}

#[test]
fn a_stack_spreads_lets_cards_go_and_gathers() {
    let index = index_of("notification-stack");
    let spread = pressed(index, start(index, 0), 0, 1_000);
    // Four cards' buttons, gather, clear, Esc.
    assert_eq!(controls_at(index, spread, 2_000).len(), 7);
    let one_gone = pressed(index, spread, 1, 2_000);
    assert_eq!(controls_at(index, one_gone, 3_000).len(), 6);
    let cleared = pressed(index, one_gone, 4, 3_000);
    assert!(shell::shell_part_moving(index, &trying(cleared, 3_100)));
    assert_eq!(
        controls_at(index, cleared, 5_000).len(),
        1,
        "the button that brings them back"
    );
}

#[test]
fn typing_narrows_the_palette_and_enter_runs_what_is_chosen() {
    let index = index_of("command-menu");
    let open = pressed(index, start(index, 0), 0, 1_000);
    let mut tried = open;
    for k in 0..3u64 {
        tried = pressed(index, tried, 0, 1_500 + k * 400);
        assert!(shell::shell_part_moving(
            index,
            &trying(tried, 1_550 + k * 400)
        ));
    }
    let ran = pressed(index, tried, 4, 3_000);
    assert_eq!(state_at(index, ran, 3_100), State::Done);
    // What answers nothing: Enter does nothing.
    let nothing = pressed(index, tried, 0, 3_000);
    assert!(shell::shell_part_press(index, &nothing, 4, 3_500).is_none());
}

#[test]
fn pickers_refuse_what_cannot_be_taken_and_say_so() {
    // A faint color is not taken as the accent.
    let color = index_of("color-picker");
    let open = pressed(color, start(color, 0), 0, 1_000);
    let left = pressed(color, open, 2, 1_500);
    let left = pressed(color, left, 2, 1_800);
    let left = pressed(color, left, 2, 2_100);
    assert_eq!(
        state_at(color, pressed(color, left, 4, 2_500), 2_600),
        State::Failed
    );
    // A day still to come has no records.
    let date = index_of("date-picker");
    let open = pressed(date, start(date, 0), 0, 1_000);
    let ahead = pressed(date, open, 1, 1_500);
    assert_eq!(
        state_at(date, pressed(date, ahead, 5, 2_000), 2_100),
        State::Failed
    );
    // A week back is taken, and the calendar goes back.
    let back = pressed(date, open, 2, 1_500);
    assert_eq!(
        state_at(date, pressed(date, back, 5, 2_000), 2_100),
        State::Done
    );
    // A range longer than the records are kept is not taken.
    let range = index_of("date-range-picker");
    let mut tried = pressed(range, start(range, 0), 7, 1_000);
    for k in 0..6u64 {
        tried = pressed(range, tried, 5, 1_100 + k * 50);
    }
    assert_eq!(
        state_at(range, pressed(range, tried, 7, 2_000), 2_100),
        State::Failed
    );
    // 02:00 falls on another run.
    let time = index_of("time-picker");
    let open = pressed(time, start(time, 0), 0, 1_000);
    let mut tried = pressed(time, open, 0, 1_200);
    let tried2 = pressed(time, tried, 3, 1_300);
    tried = tried2;
    for k in 0..6u64 {
        tried = pressed(time, tried, 0, 1_400 + k * 30);
    }
    assert_eq!(
        state_at(time, pressed(time, tried, 4, 2_000), 2_100),
        State::Failed
    );
}

#[test]
fn a_package_offered_is_taken_in_checked_and_one_unsigned_is_kept_out() {
    let index = index_of("dropzone");
    let offered = pressed(index, start(index, 0), 0, 1_000);
    assert_eq!(state_at(index, offered, 1_100), State::Hover);
    let taken = pressed(index, offered, 0, 1_500);
    assert_eq!(state_at(index, taken, 2_000), State::Running);
    assert_eq!(state_at(index, taken, 4_000), State::Done);
    let again = pressed(index, taken, 1, 4_500);
    let second = pressed(index, again, 0, 5_000);
    let taken = pressed(index, second, 0, 5_500);
    assert_eq!(state_at(index, taken, 8_000), State::Failed);
}

#[test]
fn an_edge_bounces_back_at_the_narrowest_and_drops_on_a_seat() {
    let index = index_of("resizable");
    let mut tried = start(index, 0);
    for k in 0..4u64 {
        tried = pressed(index, tried, 2, 1_000 + k * 600);
    }
    // Past the narrowest the panels may be, it springs back to it.
    let params = shell::SHELL_PARTS_SPRING;
    let spring = tried.spring();
    assert!((spring.to - 0.75).abs() < 0.001, "{spring:?}");
    assert!(shell::shell_part_moving(index, &trying(tried, 2_900)));
    assert!((spring.position(params, 5_000) - 0.75).abs() < 0.001);
    // Picked up: the seats can be pressed; one drops it there.
    let held = pressed(index, start(index, 0), 0, 1_000);
    assert_eq!(controls_at(index, held, 1_100).len(), 8);
    let dropped = pressed(index, held, 5, 1_500);
    assert!((dropped.spring().to - 0.5).abs() < 0.001);
    assert_eq!(controls_at(index, dropped, 3_000).len(), 3);
}

#[test]
fn the_view_glides_gives_past_the_end_and_comes_back() {
    let index = index_of("scroll-area");
    let end = pressed(index, start(index, 0), 5, 1_000);
    let past = pressed(index, end, 1, 4_000);
    let params = shell::SHELL_PARTS_SPRING;
    let spring = past.spring();
    let most = spring.to;
    let beyond = (4_000..4_400)
        .step_by(10)
        .map(|t| spring.position(params, t))
        .fold(f32::MIN, f32::max);
    assert!(
        beyond > most + 0.05,
        "it gives past the end: {beyond} {most}"
    );
    assert!((spring.position(params, 7_000) - most).abs() < 0.01);
    let home = pressed(index, past, 4, 8_000);
    assert!(home.spring().to.abs() < 0.001);
}

#[test]
fn a_folder_opens_with_the_keys_and_one_that_cannot_be_read_says_so() {
    let index = index_of("tree-view");
    let tried = start(index, 0);
    // From src: → opens it.
    let opened = pressed(index, tried, 3, 1_000);
    assert_eq!(state_at(index, opened, 1_100), State::Running);
    assert!(shell::shell_part_moving(index, &trying(opened, 1_100)));
    // Up to kernel, and → there.
    let mut at = tried;
    for k in 0..3u64 {
        at = pressed(index, at, 0, 1_000 + k * 200);
    }
    assert_eq!(
        state_at(index, pressed(index, at, 3, 2_000), 2_100),
        State::Failed
    );
}

#[test]
fn a_table_sorts_chooses_and_counts() {
    let index = index_of("data-table");
    let tried = start(index, 0);
    let sorted = pressed(index, tried, 1, 1_000);
    assert_ne!(sorted.value, tried.value);
    assert!(shell::shell_part_moving(index, &trying(sorted, 1_100)));
    let chosen = pressed(index, sorted, 6, 2_000);
    assert_ne!(chosen.spring_from, sorted.spring_from, "a row is chosen");
    let again = pressed(index, chosen, 6, 2_500);
    assert_eq!(again.spring_from, sorted.spring_from, "and let go");
    let wide = pressed(index, tried, 3, 1_000);
    assert_eq!(state_at(index, wide, 1_100), State::Running);
}

#[test]
fn a_form_does_not_go_on_without_what_it_needs() {
    let index = index_of("stepper-form");
    let tried = start(index, 0);
    let refused = pressed(index, tried, 3, 1_000);
    assert_eq!(state_at(index, refused, 1_100), State::Failed);
    let host = pressed(index, tried, 0, 1_000);
    let on = pressed(index, host, 3, 1_500);
    let on = pressed(index, on, 1, 2_500);
    let kept = pressed(index, on, 1, 3_500);
    assert_eq!(state_at(index, kept, 3_600), State::Done);
    assert!(!shell::shell_part_moving(index, &trying(kept, 6_000)));
}

#[test]
fn a_card_and_a_tooltip_go_to_the_next_thing_without_shutting() {
    for id in ["hover-card", "tooltip"] {
        let index = index_of(id);
        let open = pressed(index, start(index, 0), 0, 1_000);
        let moved = pressed(index, open, 1, 2_000);
        assert_eq!(moved.spring_to, open.spring_to, "{id} stays open");
        assert!(shell::shell_part_moving(index, &trying(moved, 2_050)));
        let shut = pressed(index, moved, 1, 3_000);
        assert!(
            shut.spring_to < open.spring_to,
            "{id} shuts on the same again"
        );
    }
}

#[test]
fn every_overlay_part_shows_the_same_at_rest_with_motion_off_and_long_after() {
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != ShellPartGroupV1::Overlay {
            continue;
        }
        for state in part.states {
            // Work that goes on (a light over what is being read) is not
            // at its end.
            if shell::shell_part_moving(index, &probe(*state, Some(20_000))) {
                continue;
            }
            let still = pixels(index, false, &probe(*state, None));
            let late = pixels(index, false, &probe(*state, Some(20_000)));
            assert!(
                still == late,
                "{} {state:?}: the end of its change is its look at rest",
                part.id
            );
        }
    }
}

// ---- previews for review ---------------------------------------------------------

/// What a preview of a sample to try presses: a control at a time after
/// the sample began, and the moments drawn after it.
const PREVIEW_MOMENTS: [u64; 8] = [0, 40, 90, 140, 200, 300, 450, 900];

/// The presses each sample's preview makes, one after the other: which
/// control, how long after the last.
fn preview_script(id: &str) -> &'static [(u8, u64)] {
    match id {
        "dropdown-menu" => &[
            (0, 500),
            (4, 1_000),
            (4, 60),
            (5, 1_000),
            (0, 1_500),
            (2, 1_000),
            (0, 1_500),
            (6, 300),
        ],
        "dialog" => &[
            (0, 500),
            (1, 1_000),
            (0, 2_500),
            (0, 1_000),
            (0, 1_000),
            (3, 60),
        ],
        "context-menu" => &[
            (2, 500),
            (0, 1_000),
            (2, 1_500),
            (4, 800),
            (5, 600),
            (1, 1_500),
            (4, 800),
            (4, 300),
            (5, 600),
        ],
        "hover-card" => &[
            (0, 500),
            (1, 1_000),
            (2, 60),
            (2, 1_000),
            (0, 600),
            (3, 800),
        ],
        "tooltip" => &[
            (0, 500),
            (1, 1_000),
            (2, 80),
            (4, 800),
            (4, 800),
            (3, 600),
            (6, 800),
        ],
        "toaster" => &[
            (0, 500),
            (0, 900),
            (0, 900),
            (0, 700),
            (3, 1_200),
            (2, 900),
            (1, 900),
        ],
        "notification-stack" => &[
            (0, 500),
            (1, 1_000),
            (0, 900),
            (2, 900),
            (0, 900),
            (3, 900),
            (0, 1_200),
        ],
        "command-menu" => &[
            (0, 500),
            (0, 700),
            (0, 450),
            (0, 450),
            (3, 600),
            (4, 600),
            (0, 1_500),
            (0, 300),
            (0, 300),
            (0, 300),
            (0, 300),
            (5, 800),
        ],
        "filter-menu" => &[
            (0, 500),
            (0, 800),
            (4, 700),
            (2, 700),
            (1, 700),
            (5, 700),
            (6, 700),
        ],
        "profile-menu" => &[(0, 500), (3, 700), (4, 600), (0, 1_500), (3, 700)],
        "color-picker" => &[
            (0, 500),
            (1, 800),
            (2, 60),
            (4, 800),
            (0, 1_500),
            (2, 500),
            (2, 300),
            (4, 600),
            (5, 800),
        ],
        "date-picker" => &[
            (0, 500),
            (2, 800),
            (0, 400),
            (5, 800),
            (0, 1_500),
            (3, 500),
            (3, 500),
            (5, 500),
            (4, 600),
            (6, 800),
        ],
        "date-range-picker" => &[
            (1, 500),
            (2, 900),
            (3, 900),
            (7, 600),
            (3, 300),
            (3, 300),
            (7, 600),
            (5, 800),
        ],
        "time-picker" => &[
            (0, 500),
            (1, 700),
            (1, 80),
            (3, 600),
            (0, 500),
            (4, 700),
            (0, 1_500),
            (5, 600),
        ],
        "dropzone" => &[
            (0, 500),
            (0, 900),
            (0, 2_400),
            (0, 900),
            (0, 600),
            (0, 900),
            (0, 2_400),
            (0, 900),
        ],
        "resizable" => &[
            (0, 500),
            (5, 900),
            (1, 900),
            (1, 300),
            (1, 300),
            (1, 300),
            (0, 600),
            (2, 900),
        ],
        "scroll-area" => &[
            (1, 500),
            (3, 700),
            (3, 120),
            (7, 700),
            (5, 700),
            (1, 700),
            (4, 700),
        ],
        "tree-view" => &[
            (1, 500),
            (3, 700),
            (1, 700),
            (4, 700),
            (2, 700),
            (2, 700),
            (0, 500),
            (0, 300),
            (3, 700),
        ],
        "data-table" => &[
            (5, 500),
            (5, 300),
            (6, 400),
            (1, 900),
            (1, 900),
            (7, 700),
            (3, 700),
            (6, 700),
        ],
        "stepper-form" => &[
            (3, 500),
            (0, 900),
            (1, 400),
            (3, 600),
            (1, 900),
            (0, 900),
            (1, 900),
            (1, 900),
            (0, 1_200),
        ],
        "popover" => &[
            (0, 500),
            (1, 1_000),
            (1, 1_000),
            (3, 1_000),
            (1, 1_000),
            (0, 120),
        ],
        _ => &[(0, 500), (0, 1_000), (1, 1_000), (2, 1_000), (3, 1_000)],
    }
}

/// Writes contact sheets of the overlay group's parts for design review:
/// every state through its change, and the sample to try through its
/// presses, in Midnight and Paper.
/// `KAGIROI_OVERLAY_PREVIEW_OUT=<prefix> [KAGIROI_OVERLAY_PREVIEW_IDS=a,b]
/// cargo test ... --test dawn_zero_contract_tests -- --ignored overlay_preview_dump`.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_OVERLAY_PREVIEW_OUT"]
fn overlay_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_OVERLAY_PREVIEW_OUT") else {
        return;
    };
    let only = std::env::var("KAGIROI_OVERLAY_PREVIEW_IDS").ok();
    for (index, part) in shell::shell_parts_registered().iter().enumerate() {
        if part.group != ShellPartGroupV1::Overlay {
            continue;
        }
        if let Some(only) = &only
            && !only.split(',').any(|id| id == part.id)
        {
            continue;
        }
        for preset in [ShellThemePresetV1::Midnight, ShellThemePresetV1::Paper] {
            let th = preset.theme();
            let (sw, sh) = shell::shell_part_size(&th, index, false).unwrap();
            let try_size = shell::shell_part_size(&th, index, true);
            let (tw, thh) = try_size.unwrap_or((0, 0));
            let cell_w = sw.max(tw) + 16;
            let cell_h = sh.max(thh) + 16;
            let cols = 1 + PREVIEW_MOMENTS.len();
            let script = preview_script(part.id);
            let rows = part.states.len()
                + if try_size.is_some() {
                    1 + script.len()
                } else {
                    0
                };
            let (w, h) = (cell_w as usize * cols, cell_h as usize * rows);
            let ground = th.tile;
            let px = 0xFF00_0000
                | (u32::from(ground[0]) << 16)
                | (u32::from(ground[1]) << 8)
                | u32::from(ground[2]);
            let mut buf = vec![px; w * h];
            let mut draw = |row: usize, col: usize, try_it: bool, p: &ShellPartProbeV1| {
                let r = ShellRect {
                    x: col as i32 * cell_w + 8,
                    y: row as i32 * cell_h + 8,
                    w: if try_it { tw } else { sw },
                    h: if try_it { thh } else { sh },
                };
                shell::shell_part_draw(&mut buf, w, h, th, index, r, p, ground);
            };
            for (row, state) in part.states.iter().enumerate() {
                draw(row, 0, false, &probe(*state, None));
                for (col, at) in PREVIEW_MOMENTS.iter().enumerate() {
                    draw(row, col + 1, false, &probe(*state, Some(*at)));
                }
            }
            if try_size.is_some() {
                let mut tried = ShellPartsTryV1::start(index as u16, 1_000);
                let mut at = 1_000;
                let first = part.states.len();
                draw(first, 0, true, &trying(tried, 0));
                for (n, (control, after)) in script.iter().enumerate() {
                    at += after;
                    if let Some(next) = shell::shell_part_press(index, &tried, *control, at) {
                        tried = next;
                    }
                    for (col, later) in PREVIEW_MOMENTS.iter().enumerate() {
                        draw(first + 1 + n, col + 1, true, &trying(tried, at + later));
                    }
                    draw(first + 1 + n, 0, true, &trying(tried, 0));
                }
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
