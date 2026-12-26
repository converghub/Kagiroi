//! Host tests of the effects group's parts. Written by the effects group alone;
//! included by `shell_parts_tests.rs`, whose helpers (`index_of`, `probe`,
//! `trying`, `viewing_parts`, `choosing`) they may use. The checks every
//! part passes (inside its rectangle, still at rest, its controls inside
//! it, the table in `PARTS.md`) run there for every registered part; here go
//! the checks of what one part does.

use super::super::shell::{
    self, ShellPartProbeV1, ShellPartStateV1 as State, ShellPartsTryV1, ShellRect, ShellThemeV1,
};
use super::{index_of, probe, trying};

#[test]
fn a_changed_number_rolls_and_then_stands() {
    let index = index_of("number-ticker");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let up = shell::shell_part_press(index, &start, 0, 1_000).unwrap();
    assert_eq!((up.value, up.was), (1, 0));
    assert!(shell::shell_part_moving(index, &trying(up, 1_300)));
    assert!(!shell::shell_part_moving(index, &trying(up, 3_000)));
    let down = shell::shell_part_press(index, &up, 0, 3_000).unwrap();
    assert_eq!((down.value, down.was), (0, 1));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Idle, Some(10))
    ));
}

#[test]
fn the_light_passes_only_while_the_reading_goes_on() {
    let index = index_of("shimmer-loader");
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Running, Some(90_000))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Idle, Some(10))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Done, Some(5_000))
    ));
}

#[test]
fn a_flowing_ground_flows_only_while_its_work_goes_on_and_stands_with_motion_off() {
    for id in [
        "apricot-gradient",
        "iris-gradient",
        "lagoon-gradient",
        "gradient-text",
        "gradient-floor",
    ] {
        let index = index_of(id);
        assert!(
            shell::shell_part_moving(index, &probe(State::Running, Some(60_000))),
            "{id} flows while it runs"
        );
        assert!(
            !shell::shell_part_moving(index, &probe(State::Running, None)),
            "{id} stands with motion off"
        );
        assert!(
            !shell::shell_part_moving(index, &probe(State::Idle, Some(100))),
            "{id} stands while nothing runs"
        );
    }
    // The colors move on with the clock, and stand where they start with
    // it stopped.
    let index = index_of("iris-gradient");
    let th = ShellThemeV1::MIDNIGHT;
    let draw = |p: &ShellPartProbeV1| {
        let (w, h) = shell::shell_part_size(&th, index, false).unwrap();
        let mut buf = vec![0u32; (w * h) as usize];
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
    };
    let a = draw(&probe(State::Running, Some(1_000)));
    let b = draw(&probe(State::Running, Some(7_000)));
    assert_ne!(a, b, "the colors flow");
    assert_eq!(
        draw(&probe(State::Running, None)),
        draw(&probe(State::Idle, None)),
        "with motion off a ground is the same picture as at rest"
    );
}

#[test]
fn the_words_of_a_reply_arrive_and_then_rest_by_themselves() {
    let index = index_of("text-reveal");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let arriving = shell::shell_part_press(index, &start, 0, 1_000).expect("it takes the words");
    assert_eq!(
        shell::shell_part_try_state(index, &arriving, 1_500),
        Some(State::Running)
    );
    assert!(shell::shell_part_moving(index, &trying(arriving, 1_500)));
    // Not again while they arrive.
    assert!(shell::shell_part_press(index, &arriving, 0, 1_500).is_none());
    // All of them are there in a few seconds; then the caret goes and it
    // rests.
    assert_eq!(
        shell::shell_part_try_state(index, &arriving, 5_000),
        Some(State::Done)
    );
    assert!(!shell::shell_part_moving(index, &trying(arriving, 9_000)));
    assert!(shell::shell_part_press(index, &arriving, 0, 9_000).is_some());
}

#[test]
fn a_press_on_the_grid_puts_a_mark_where_the_pointer_was_let_go() {
    let index = index_of("grid-background");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let pointed = ShellPartsTryV1 {
        pointer_down: Some((40, 30)),
        pointer_up: Some((64, 50)),
        ..start
    };
    let marked = shell::shell_part_press(index, &pointed, 0, 1_000).expect("pressed");
    assert_eq!(
        marked.value & 0x4000,
        0x4000,
        "where the pointer was let go"
    );
    assert_eq!((marked.value & 0x7F, (marked.value >> 7) & 0x7F), (32, 25));
    assert!(shell::shell_part_moving(index, &trying(marked, 1_100)));
    assert!(!shell::shell_part_moving(index, &trying(marked, 3_000)));
    // By the keys the mark steps on from the middle.
    let keyed = shell::shell_part_press(index, &start, 0, 1_000).expect("pressed");
    let next = shell::shell_part_press(index, &keyed, 0, 2_000).expect("pressed");
    assert_eq!(keyed.value, 0x2000);
    assert_eq!(next.value, 0x2001);
}

#[test]
fn a_leaning_card_is_chosen_and_let_go_and_stands_flat_without_motion() {
    let index = index_of("tilt-card");
    let start = ShellPartsTryV1::start(index as u16, 0);
    let chosen = shell::shell_part_press(index, &start, 0, 1_000).expect("pressed");
    assert_eq!(chosen.value, 1);
    assert!(shell::shell_part_moving(index, &trying(chosen, 1_100)));
    assert!(!shell::shell_part_moving(index, &trying(chosen, 2_000)));
    let again = shell::shell_part_press(index, &chosen, 0, 3_000).expect("pressed");
    assert_eq!(again.value, 0);
    // Leaning toward the pointer takes its lean, then stands.
    assert!(shell::shell_part_moving(
        index,
        &probe(State::Hover, Some(40))
    ));
    assert!(!shell::shell_part_moving(
        index,
        &probe(State::Hover, Some(2_000))
    ));
}
