//! The caret's blink as a function of the time (`ui/terminal/blink.rs`).

use super::caret_blink::{BLINK_FOR_MS, BLINK_HALF_MS, CaretPhase, caret_phase};

#[test]
fn the_caret_stays_shown_for_a_half_after_it_moves_then_goes_out() {
    let moved = 10_000;
    assert_eq!(
        caret_phase(moved, moved),
        CaretPhase {
            shown: true,
            next_ms: Some(moved + BLINK_HALF_MS)
        }
    );
    assert!(caret_phase(moved + BLINK_HALF_MS - 1, moved).shown);
    assert_eq!(
        caret_phase(moved + BLINK_HALF_MS, moved),
        CaretPhase {
            shown: false,
            next_ms: Some(moved + 2 * BLINK_HALF_MS)
        }
    );
    assert!(caret_phase(moved + 2 * BLINK_HALF_MS, moved).shown);
}

#[test]
fn each_phase_ends_when_the_next_begins() {
    // Woken at the time a phase gives, the caret is in the other phase: no
    // wake finds it unchanged, and none comes before it changes.
    let moved = 777;
    let mut now = moved;
    let mut shown = true;
    let mut changes = 0;
    while let Some(next) = caret_phase(now, moved).next_ms {
        assert!(next > now);
        assert_eq!(caret_phase(now, moved).shown, shown);
        assert_eq!(caret_phase(next - 1, moved).shown, shown);
        shown = caret_phase(next, moved).shown;
        now = next;
        changes += 1;
    }
    assert_eq!(changes, BLINK_FOR_MS / BLINK_HALF_MS);
    assert!(shown);
}

#[test]
fn after_a_while_without_moving_it_stays_shown_and_asks_for_no_wake() {
    let moved = 5;
    assert_eq!(caret_phase(moved + BLINK_FOR_MS, moved), CaretPhase::STEADY);
    assert_eq!(
        caret_phase(moved + 60 * BLINK_FOR_MS, moved),
        CaretPhase::STEADY
    );
    // The last half before it settles is out, and ends at the settling.
    let last = caret_phase(moved + BLINK_FOR_MS - 1, moved);
    assert!(!last.shown);
    assert_eq!(last.next_ms, Some(moved + BLINK_FOR_MS));
}

#[test]
fn a_clock_behind_the_move_reads_as_just_moved() {
    assert_eq!(caret_phase(100, 400), caret_phase(400, 400));
}
