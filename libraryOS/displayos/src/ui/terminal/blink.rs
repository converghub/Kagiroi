//! When the terminal's caret is shown, as a function of the time alone.
//!
//! The caret stays shown for a while after each keystroke or move, then
//! goes out and comes back every `BLINK_HALF_MS`. After `BLINK_FOR_MS` of
//! quiet it stays shown and asks for no more wakes, so an idle desktop
//! sleeps. Each phase ends at a time this gives, which the shell arms as a
//! timer: the caret is drawn at the change, never left out until some other
//! wake happens to come (which made it vanish for a single frame before).

/// How long the caret is shown, and then out, while it blinks.
pub const BLINK_HALF_MS: u64 = 530;
/// How long it blinks after the last keystroke or move. A whole number of
/// blinks, so it ends shown.
pub const BLINK_FOR_MS: u64 = 20 * BLINK_HALF_MS;

const _: () = assert!(BLINK_FOR_MS % (2 * BLINK_HALF_MS) == 0);

/// Whether the caret is shown now, and when that next changes (`None`: it
/// stays shown until the next keystroke or move).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaretPhase {
    pub shown: bool,
    pub next_ms: Option<u64>,
}

impl CaretPhase {
    /// Shown, and not blinking.
    pub const STEADY: Self = Self {
        shown: true,
        next_ms: None,
    };
}

/// The caret's phase at `now_ms` when it last moved at `moved_ms`.
pub fn caret_phase(now_ms: u64, moved_ms: u64) -> CaretPhase {
    let quiet = now_ms.saturating_sub(moved_ms);
    if quiet >= BLINK_FOR_MS {
        return CaretPhase::STEADY;
    }
    let half = quiet / BLINK_HALF_MS;
    CaretPhase {
        shown: half % 2 == 0,
        next_ms: Some(moved_ms + (half + 1) * BLINK_HALF_MS),
    }
}
