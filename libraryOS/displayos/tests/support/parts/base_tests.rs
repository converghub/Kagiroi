//! Host tests of the base group's parts. Written by the base group alone;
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

/// The sample of part `id` as it starts at `at_ms`.
fn start(id: &str, at_ms: u64) -> (usize, ShellPartsTryV1) {
    let index = index_of(id);
    (index, ShellPartsTryV1::start(index as u16, at_ms))
}

/// The sample after control `control` was pressed at `at_ms`.
fn pressed(index: usize, tried: &ShellPartsTryV1, control: u8, at_ms: u64) -> ShellPartsTryV1 {
    shell::shell_part_press(index, tried, control, at_ms)
        .unwrap_or_else(|| panic!("control {control} of part {index} answers at {at_ms}"))
}

/// The controls of the sample to try as `tried` left it at `at_ms`, in a
/// rectangle at the origin.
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

#[test]
fn a_pressed_button_works_then_ends_with_its_mark_and_starts_over() {
    let index = index_of("button");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let working = shell::shell_part_press(index, &start, 0, 1_000).unwrap();
    assert_eq!(
        shell::shell_part_try_state(index, &working, 1_500),
        Some(State::Running)
    );
    assert_eq!(
        shell::shell_part_try_state(index, &working, 2_400),
        Some(State::Done)
    );
    // While it works it cannot be pressed again; once done it starts over.
    assert!(shell::shell_part_press(index, &working, 0, 1_500).is_none());
    let again = shell::shell_part_press(index, &working, 0, 3_000).unwrap();
    assert_eq!(again.state, State::Idle);
    assert!(shell::shell_part_moving(index, &trying(working, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(working, 9_000)));
}

#[test]
fn a_spinner_turns_only_while_there_is_work() {
    let index = index_of("spinner");
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Running, Some(60_000))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Idle, Some(100))
    ));
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Done, Some(100))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Done, Some(2_000))
    ));
}

#[test]
fn an_icon_button_switches_its_own_thing_and_says_what_it_did() {
    let (index, tried) = start("icon-button", 0);
    assert_eq!(controls_of(index, &tried, 0).len(), 3);
    // The side column, then the light: each press flips one bit alone.
    let side = pressed(index, &tried, 0, 1_000);
    assert_eq!(side.value, 0b001);
    let light = pressed(index, &side, 2, 2_000);
    assert_eq!(light.value, 0b101);
    assert!(shell::shell_part_moving(index, &trying(light, 2_100)));
    assert!(!shell::shell_part_moving(index, &trying(light, 3_000)));
    assert!(shell::shell_part_press(index, &light, 3, 3_000).is_none());
}

#[test]
fn the_box_for_all_follows_its_rows_and_switches_them_together() {
    let (index, tried) = start("checkbox", 0);
    // The row for all and the four panels.
    assert_eq!(controls_of(index, &tried, 0).len(), 5);
    // One panel off: the row for all shows a dash; pressed, all come on.
    let one_off = pressed(index, &tried, 4, 1_000);
    assert_eq!(one_off.value, 0b1000);
    let all_on = pressed(index, &one_off, 0, 2_000);
    assert_eq!(all_on.value, 0);
    // All on, the row for all takes them all off.
    let all_off = pressed(index, &all_on, 0, 3_000);
    assert_eq!(all_off.value, 0b1111);
    // The marks land and then rest.
    assert!(shell::shell_part_moving(index, &trying(all_off, 3_200)));
    assert!(!shell::shell_part_moving(index, &trying(all_off, 3_600)));
    // A box that is checked on its own draws its mark, then rests.
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Done, Some(300))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Done, Some(600))
    ));
}

#[test]
fn a_switch_pressed_again_on_its_way_turns_back_from_where_it_is() {
    let (index, tried) = start("switch", 0);
    let params = shell::SHELL_PARTS_SPRING;
    let on = pressed(index, &tried, 0, 1_000);
    assert_eq!(on.value, 1);
    let spring = on.spring();
    let mid = spring.position(params, 1_060);
    assert!(mid > 0.05 && mid < 0.95, "on its way: {mid}");
    let back = pressed(index, &on, 0, 1_060);
    assert_eq!(back.value, 0);
    let turned = back.spring();
    // No jump, and the speed it had carries on.
    assert!((turned.position(params, 1_060) - mid).abs() < 0.002);
    assert!((turned.state(params, 1_060).1 - spring.state(params, 1_060).1).abs() < 0.01);
    assert!(shell::shell_part_moving(index, &trying(back, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(back, 4_000)));
    // A change that is not written is sent back, and comes to rest off.
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Failed, Some(400))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Failed, Some(3_000))
    ));
}

#[test]
fn new_records_come_under_their_mark_and_the_mark_goes_once_they_are_read() {
    let (index, tried) = start("separator", 0);
    let arrived = pressed(index, &tried, 0, 1_000);
    assert_eq!(arrived.value, 1);
    assert!(shell::shell_part_moving(index, &trying(arrived, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(arrived, 2_000)));
    let read = pressed(index, &arrived, 0, 2_000);
    assert_eq!(read.value, 2);
    let again = pressed(index, &read, 0, 3_000);
    assert_eq!(again.value, 0);
}

#[test]
fn the_keys_of_the_sample_are_rows_of_the_shells_table_and_come_up_again() {
    // The rows the sample shows are the shell's own (`keys.rs`).
    let rows: Vec<(&[&str], &str)> = shell::shell_key_rows(false)
        .map(|(_, keys, what)| (keys, what))
        .collect();
    for (keys, what) in [
        (&["Ctrl+P"][..], "探して実行"),
        (&["Alt+Tab"][..], "窓を切り替える"),
        (&["Ctrl+Z", "Ctrl+Shift+Z"][..], "取り消し・やり直し"),
    ] {
        assert!(
            rows.iter().any(|(k, w)| *k == keys && *w == what),
            "{keys:?} {what} is in the table of keys"
        );
    }
    let (index, tried) = start("kbd", 0);
    let chord = pressed(index, &tried, 2, 1_000);
    assert!(shell::shell_part_moving(index, &trying(chord, 1_300)));
    // Down one after another, held, and up again.
    assert!(!shell::shell_part_moving(index, &trying(chord, 2_100)));
}

#[test]
fn a_text_field_takes_the_keys_is_cleared_put_back_and_refuses_an_empty_name() {
    // The value's bits: the field has the keyboard (1), cleared (2), saved
    // (4), refused (8), and the text is the one typed (16).
    let (index, tried) = start("text-field", 0);
    // The field, the button inside it and the button that saves; the field
    // takes what is typed.
    assert_eq!(controls_of(index, &tried, 0).len(), 3);
    let focused = pressed(index, &tried, 0, 1_000);
    assert_eq!(focused.value, 1 | 16);
    assert_eq!(focused.text.as_str(), "kagi-sh", "the name to type into");
    let cleared = pressed(index, &focused, 1, 2_000);
    assert_eq!(cleared.value, 1 | 2 | 16);
    assert!(cleared.text.is_empty());
    // An empty name is not taken.
    let refused = pressed(index, &cleared, 2, 3_000);
    assert_eq!(refused.value, 1 | 2 | 8 | 16);
    assert!(shell::shell_part_moving(index, &trying(refused, 3_100)));
    // Put back, then saved: the field lets the keyboard go.
    let back = pressed(index, &refused, 1, 4_000);
    assert_eq!(back.value, 1 | 16);
    assert_eq!(back.text.as_str(), "kagi-sh");
    let saved = pressed(index, &back, 2, 5_000);
    assert_eq!(saved.value, 4 | 16);
    assert!(!shell::shell_part_moving(index, &trying(saved, 7_000)));
    // What was typed is what is saved: a slash is not taken.
    let slashed = pressed(index, &back.with_text("kagi/sh"), 2, 6_000);
    assert_eq!(slashed.value & 8, 8);
    let typed = pressed(index, &back.with_text("作業 1"), 2, 6_000);
    assert_eq!(typed.value & (4 | 8), 4);
    assert_eq!(typed.text.as_str(), "作業 1");
}

#[test]
fn a_select_opens_chooses_and_folds_away() {
    let (index, tried) = start("select", 0);
    assert_eq!(controls_of(index, &tried, 0).len(), 1, "closed: the box");
    let open = pressed(index, &tried, 0, 1_000);
    assert_eq!(open.value, 4);
    assert_eq!(
        controls_of(index, &open, 1_500).len(),
        5,
        "open: the box and 4 looks"
    );
    assert!(shell::shell_part_moving(index, &trying(open, 1_100)));
    // Paper, the third look.
    let paper = pressed(index, &open, 3, 2_000);
    assert_eq!(paper.value, 2);
    assert_eq!(controls_of(index, &paper, 2_500).len(), 1);
    assert!(!shell::shell_part_moving(index, &trying(paper, 3_000)));
    // A look cannot be chosen while the list is closed.
    assert!(shell::shell_part_press(index, &paper, 2, 3_000).is_none());
}

#[test]
fn the_piece_of_a_segmented_control_turns_back_from_where_it_is() {
    let (index, tried) = start("segmented-control", 0);
    let params = shell::SHELL_PARTS_SPRING;
    let tree = pressed(index, &tried, 2, 1_000);
    let spring = tree.spring();
    let mid = spring.position(params, 1_070);
    assert!(mid > 0.2 && mid < 1.9, "on its way: {mid}");
    let list = pressed(index, &tree, 0, 1_070);
    assert_eq!(list.value, 0);
    assert!((list.spring().position(params, 1_070) - mid).abs() < 0.002);
    assert!(shell::shell_part_moving(index, &trying(list, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(list, 4_000)));
}

#[test]
fn a_toggle_group_has_one_place_chosen_at_a_time() {
    let (index, tried) = start("toggle-group", 0);
    assert_eq!(controls_of(index, &tried, 0).len(), 3);
    // On the right as it starts; the left, then hidden.
    let left = pressed(index, &tried, 0, 1_000);
    let hidden = pressed(index, &left, 2, 2_000);
    let right = pressed(index, &hidden, 1, 3_000);
    assert_eq!(right.value, tried.value);
    assert_ne!(left.value, hidden.value);
    assert!(shell::shell_part_moving(index, &trying(hidden, 2_100)));
    assert!(!shell::shell_part_moving(index, &trying(hidden, 3_000)));
}

#[test]
fn the_skeleton_stands_still_while_it_reads_then_gives_way_to_the_rows_or_to_why_not() {
    let (index, tried) = start("skeleton", 0);
    assert_eq!(
        shell::shell_part_try_state(index, &tried, 500),
        Some(State::Done),
        "read long ago"
    );
    let reading = pressed(index, &tried, 0, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &reading, 1_600),
        Some(State::Running)
    );
    // Nothing to press while it reads.
    assert!(controls_of(index, &reading, 1_600).is_empty());
    assert!(shell::shell_part_press(index, &reading, 0, 1_600).is_none());
    assert_eq!(
        shell::shell_part_try_state(index, &reading, 2_300),
        Some(State::Done)
    );
    let nothing = pressed(index, &tried, 1, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &nothing, 2_300),
        Some(State::Failed)
    );
    // The shapes do not move on their own; the rows come, then rest.
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Running, Some(400))
    ));
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Done, Some(100))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Done, Some(1_000))
    ));
}

#[test]
fn an_avatar_pressed_says_who_it_is_and_pressed_again_says_nothing() {
    let (index, tried) = start("avatar", 0);
    assert_eq!(controls_of(index, &tried, 0).len(), 4);
    let agent = pressed(index, &tried, 1, 1_000);
    assert_eq!(agent.value, 2);
    let service = pressed(index, &agent, 3, 2_000);
    assert_eq!(service.value, 4);
    let none = pressed(index, &service, 3, 3_000);
    assert_eq!(none.value, 0);
    // An agent at work is ringed once, then still.
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Running, Some(100))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Running, Some(1_000))
    ));
}

#[test]
fn the_way_leads_back_up_and_down_again() {
    let (index, tried) = start("breadcrumb", 0);
    // Two steps lead back; there is nothing deeper.
    assert_eq!(controls_of(index, &tried, 0).len(), 2);
    let top = pressed(index, &tried, 0, 1_000);
    assert_eq!(controls_of(index, &top, 2_000).len(), 1, "only down again");
    let down = pressed(index, &top, 0, 2_000);
    let deepest = pressed(index, &down, 1, 3_000);
    assert_eq!(deepest.value, tried.value);
    assert!(shell::shell_part_moving(index, &trying(down, 2_100)));
    assert!(!shell::shell_part_moving(index, &trying(down, 2_500)));
}

#[test]
fn tags_are_added_taken_out_and_the_root_is_not_taken() {
    let (index, tried) = start("tag-input", 0);
    // Two tags' buttons and the place typing goes.
    assert_eq!(controls_of(index, &tried, 0).len(), 3);
    let tmp = pressed(index, &tried, 2, 1_000);
    let claude = pressed(index, &tmp, 3, 2_000);
    assert_eq!(controls_of(index, &claude, 3_000).len(), 5);
    // The root stays typed, marked, and is not a tag.
    let root = pressed(index, &claude, 4, 3_000);
    assert_eq!(root.value & 0x80, 0x80);
    assert_eq!(controls_of(index, &root, 4_000).len(), 5);
    let let_go = pressed(index, &root, 4, 4_000);
    assert_eq!(let_go.value & 0x80, 0);
    // The first tag taken out.
    let out = pressed(index, &let_go, 0, 5_000);
    assert_eq!(controls_of(index, &out, 6_000).len(), 4);
    assert!(shell::shell_part_moving(index, &trying(out, 5_100)));
    assert!(!shell::shell_part_moving(index, &trying(out, 6_000)));
}

#[test]
fn a_request_grows_with_its_lines_is_sent_and_an_empty_one_is_not() {
    let (index, tried) = start("text-area", 0);
    // The box, add, clear and send.
    assert_eq!(controls_of(index, &tried, 0).len(), 4);
    let one = pressed(index, &tried, 1, 1_000);
    let two = pressed(index, &one, 1, 2_000);
    assert_eq!(two.value & 7, 2);
    let sent = pressed(index, &two, 3, 3_000);
    assert_eq!(sent.value & 7, 0, "the box is empty for the next");
    assert_eq!(sent.value & 16, 16);
    let empty = pressed(index, &sent, 3, 4_000);
    assert_eq!(empty.value & 32, 32, "nothing written is not sent");
    // Every sentence: past the limit, not sent.
    let mut long = tried;
    for at in 0..5u64 {
        long = pressed(index, &long, 1, 5_000 + at * 100);
    }
    let refused = pressed(index, &long, 3, 6_000);
    assert_eq!(refused.value & 32, 32);
    assert!(shell::shell_part_moving(index, &trying(refused, 6_100)));
    assert!(!shell::shell_part_moving(index, &trying(refused, 9_000)));
}

#[test]
fn a_number_steps_within_its_range_and_a_step_past_it_is_not_taken() {
    let (index, tried) = start("number-input", 0);
    let mut at = tried;
    for k in 0..4u64 {
        at = pressed(index, &at, 1, 1_000 + k * 1_000);
    }
    // 100 to 120 in four steps; the fifth is not taken.
    let past = pressed(index, &at, 1, 6_000);
    assert_eq!(past.value & 0xFF, at.value & 0xFF);
    assert_eq!(past.value & 0x100, 0x100);
    let down = pressed(index, &past, 0, 7_000);
    assert_eq!(down.value & 0x100, 0);
    assert!(shell::shell_part_moving(index, &trying(down, 7_300)));
    assert!(!shell::shell_part_moving(index, &trying(down, 9_000)));
}

#[test]
fn a_number_typed_is_checked_then_joins_or_is_taken_back() {
    let (index, tried) = start("otp-input", 0);
    let mut at = tried;
    for k in 0..6u64 {
        at = pressed(index, &at, 0, 1_000 + k * 400);
    }
    assert_eq!(
        shell::shell_part_try_state(index, &at, 3_100),
        Some(State::Running)
    );
    // Nothing to press while it is checked; the ring turns.
    assert!(controls_of(index, &at, 3_100).is_empty());
    assert!(shell::shell_part_moving(index, &trying(at, 3_100)));
    assert_eq!(
        shell::shell_part_try_state(index, &at, 4_200),
        Some(State::Done)
    );
    // What came of it: only clearing goes on.
    assert_eq!(controls_of(index, &at, 5_000).len(), 1);
    let cleared = pressed(index, &at, 0, 5_000);
    assert_eq!(
        shell::shell_part_try_state(index, &cleared, 5_100),
        Some(State::Idle)
    );
    let wrong = pressed(index, &cleared, 1, 6_000);
    assert_eq!(
        shell::shell_part_try_state(index, &wrong, 7_200),
        Some(State::Failed)
    );
    assert!(!shell::shell_part_moving(index, &trying(wrong, 9_000)));
}

#[test]
fn a_command_written_is_looked_for_and_found_or_not() {
    let (index, tried) = start("form-field", 0);
    let checked = pressed(index, &tried, 1, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &checked, 1_500),
        Some(State::Running)
    );
    assert!(shell::shell_part_moving(index, &trying(checked, 1_500)));
    assert_eq!(
        shell::shell_part_try_state(index, &checked, 2_000),
        Some(State::Done)
    );
    let mistyped = pressed(index, &checked, 2, 3_000);
    assert_eq!(
        shell::shell_part_try_state(index, &mistyped, 4_000),
        Some(State::Failed)
    );
    assert!(!shell::shell_part_moving(index, &trying(mistyped, 9_000)));
    // The ring turns only while it looks.
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Running, Some(60_000))
    ));
}

#[test]
fn an_answer_is_given_changed_and_taken_back() {
    let (index, tried) = start("rating", 0);
    assert_eq!(controls_of(index, &tried, 0).len(), 2);
    let helped = pressed(index, &tried, 0, 1_000);
    assert_eq!(helped.value, 1);
    // Given, it can be taken back.
    assert_eq!(controls_of(index, &helped, 2_000).len(), 3);
    assert!(
        shell::shell_part_press(index, &helped, 0, 2_000).is_none(),
        "given already"
    );
    let changed = pressed(index, &helped, 1, 2_000);
    assert_eq!(changed.value, 2);
    let back = pressed(index, &changed, 2, 3_000);
    assert_eq!(back.value, 0);
    assert!(shell::shell_part_moving(index, &trying(back, 3_100)));
    assert!(!shell::shell_part_moving(index, &trying(back, 4_000)));
}

#[test]
fn a_reply_goes_to_the_agent_and_lands() {
    let (index, tried) = start("reaction-bar", 0);
    assert!(!shell::shell_part_moving(index, &trying(tried, 500)));
    let sent = pressed(index, &tried, 1, 1_000);
    assert_eq!(sent.value, 2);
    assert_eq!(
        shell::shell_part_try_state(index, &sent, 1_300),
        Some(State::Running)
    );
    // While it goes there is nothing to press; the ring turns.
    assert!(controls_of(index, &sent, 1_300).is_empty());
    assert!(shell::shell_part_moving(index, &trying(sent, 1_300)));
    assert_eq!(
        shell::shell_part_try_state(index, &sent, 1_800),
        Some(State::Done)
    );
    assert!(!shell::shell_part_moving(index, &trying(sent, 4_000)));
    // Another reply goes in its place; the same one is not sent twice.
    assert!(shell::shell_part_press(index, &sent, 1, 4_000).is_none());
    let other = pressed(index, &sent, 2, 4_000);
    assert_eq!(other.value, 3);
}

#[test]
fn the_letters_narrow_the_names_and_one_is_chosen() {
    let (index, tried) = start("combobox", 0);
    // The field and the button that takes a letter back.
    assert_eq!(controls_of(index, &tried, 0).len(), 2);
    let open = pressed(index, &tried, 0, 1_000);
    // "co": claude-code, codex, coreutils (those starting with it first).
    assert_eq!(controls_of(index, &open, 2_000).len(), 2 + 3);
    let wider = pressed(index, &open, 1, 2_000);
    assert_eq!(
        controls_of(index, &wider, 3_000).len(),
        2 + 5,
        "c: five shown"
    );
    assert!(shell::shell_part_moving(index, &trying(wider, 2_100)));
    // The first of "c" is chosen and the list folds.
    let chosen = pressed(index, &wider, 2, 3_000);
    assert_eq!(chosen.value & 1, 0);
    assert_eq!(controls_of(index, &chosen, 4_000).len(), 2);
    assert!(!shell::shell_part_moving(index, &trying(chosen, 5_000)));
}

#[test]
fn the_pages_go_on_and_back_with_the_range_of_records() {
    let (index, tried) = start("pagination", 0);
    // Back, the pages in view but the one shown, on.
    let n = controls_of(index, &tried, 0).len();
    assert!((5..=8).contains(&n), "{n} controls");
    let on = pressed(index, &tried, (n - 1) as u8, 1_000);
    assert_eq!(on.value, 1, "page 6");
    assert!(shell::shell_part_moving(index, &trying(on, 1_200)));
    assert!(!shell::shell_part_moving(index, &trying(on, 3_000)));
    // Page 1: back is not offered.
    let first = pressed(index, &on, 1, 3_000);
    let at_first = controls_of(index, &first, 4_000);
    assert_eq!(
        pressed(index, &first, (at_first.len() - 1) as u8, 4_000).value,
        first.value + 1
    );
}

#[test]
fn the_first_package_fills_an_empty_list_and_it_empties_again() {
    let (index, tried) = start("empty-state", 0);
    let installing = pressed(index, &tried, 0, 1_000);
    assert_eq!(
        shell::shell_part_try_state(index, &installing, 1_500),
        Some(State::Running)
    );
    assert!(controls_of(index, &installing, 1_500).is_empty());
    assert_eq!(
        shell::shell_part_try_state(index, &installing, 2_300),
        Some(State::Done)
    );
    let empty = pressed(index, &installing, 0, 4_000);
    assert_eq!(
        shell::shell_part_try_state(index, &empty, 4_100),
        Some(State::Idle)
    );
    assert!(!shell::shell_part_moving(index, &trying(empty, 6_000)));
}

#[test]
fn every_base_part_chosen_draws_again_cell_by_cell_as_the_full_render() {
    super::group_draws_again_after_quick_presses(ShellPartGroupV1::Base);
}

// ---- previews for design review ------------------------------------------------------

/// Writes, for each part of the base group, a sheet of its states (at rest
/// and through their change) and of its sample to try as its controls are
/// pressed, in each look:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored base_preview_dump`.
/// `KAGIROI_SHELL_PREVIEW_PARTS=a,b` limits it to some parts.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn base_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let only: Option<Vec<String>> = std::env::var("KAGIROI_SHELL_PREVIEW_PARTS")
        .ok()
        .map(|list| list.split(',').map(str::to_string).collect());
    let parts = shell::shell_parts_registered();
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        let ground: [u8; 3] = core::array::from_fn(|i| {
            (th.tile[i] as f32 + (th.card[i] as f32 - th.tile[i] as f32) * 0.55) as u8
        });
        for (index, part) in parts.iter().enumerate() {
            if part.group != ShellPartGroupV1::Base {
                continue;
            }
            if let Some(only) = &only
                && !only.iter().any(|id| id == part.id)
            {
                continue;
            }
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
                let mut row = vec![(true, trying(tried, 0))];
                let controls = controls_of(index, &tried, 2_000).len();
                rows.push((tph, row.clone()));
                for control in 0..controls.min(8) {
                    let mut now = tried;
                    for press in 0..2u64 {
                        let at = 2_000 + press * 3_000;
                        let Some(next) = shell::shell_part_press(index, &now, control as u8, at)
                        else {
                            break;
                        };
                        now = next;
                        row = vec![(true, trying(now, 0))];
                        for t in MOMENTS {
                            row.push((true, trying(now, at + t)));
                        }
                        rows.push((tph, row));
                    }
                }
            }
            let cols = 1 + MOMENTS.len();
            let w = (cell_w * cols as i32) as usize;
            let h = rows.iter().map(|(h, _)| h + pad * 2).sum::<i32>() as usize;
            let mut buf = vec![
                0xFF00_0000
                    | (u32::from(th.tile[0]) << 16)
                    | (u32::from(th.tile[1]) << 8)
                    | u32::from(th.tile[2]);
                w * h
            ];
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
                    let stage = ShellRect {
                        x: r.x - 4,
                        y: r.y - 4,
                        w: cw + 8,
                        h: ch + 8,
                    };
                    for yy in stage.y.max(0)..stage.bottom().min(h as i32) {
                        for xx in stage.x.max(0)..stage.right().min(w as i32) {
                            buf[yy as usize * w + xx as usize] = 0xFF00_0000
                                | (u32::from(ground[0]) << 16)
                                | (u32::from(ground[1]) << 8)
                                | u32::from(ground[2]);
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
