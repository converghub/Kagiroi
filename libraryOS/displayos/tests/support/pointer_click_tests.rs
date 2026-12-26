//! Presses counted as single, double and triple clicks (`ui/pointer/clicks.rs`).

use crate::clicks::{CLICK_GAP_MS, CLICK_SLOP_PX, Clicks};

#[test]
fn presses_close_in_time_and_place_count_up_to_three_then_start_over() {
    let mut clicks = Clicks::NONE;
    assert_eq!(clicks.press(1_000, 100, 50), 1);
    assert_eq!(clicks.press(1_200, 101, 51), 2);
    assert_eq!(clicks.press(1_200 + CLICK_GAP_MS, 100, 50), 3);
    assert_eq!(clicks.press(1_700, 100, 50), 1);
}

#[test]
fn a_late_or_distant_press_is_a_single_click() {
    let mut clicks = Clicks::NONE;
    clicks.press(1_000, 100, 50);
    assert_eq!(clicks.press(1_001 + CLICK_GAP_MS, 100, 50), 1);
    assert_eq!(
        clicks.press(1_100 + CLICK_GAP_MS, 100 + CLICK_SLOP_PX + 1, 50),
        1
    );
    assert_eq!(
        clicks.press(1_200 + CLICK_GAP_MS, 100 + CLICK_SLOP_PX + 1, 50),
        2
    );
    // A drag in between makes the next press a single click.
    clicks.reset();
    assert_eq!(
        clicks.press(1_250 + CLICK_GAP_MS, 100 + CLICK_SLOP_PX + 1, 50),
        1
    );
}

#[test]
fn the_first_press_ever_is_a_single_click_even_at_time_zero() {
    let mut clicks = Clicks::NONE;
    assert_eq!(clicks.press(0, 0, 0), 1);
}
