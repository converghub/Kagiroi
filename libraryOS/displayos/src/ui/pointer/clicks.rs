//! Presses counted as single, double and triple clicks. Pure.

/// The longest pause between the presses of one double or triple click.
pub const CLICK_GAP_MS: u64 = 450;
/// How far the pointer may move between them, in pixels each way.
pub const CLICK_SLOP_PX: i32 = 4;

/// The presses seen so far of the click under way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clicks {
    at_ms: u64,
    x: i32,
    y: i32,
    count: u8,
}

impl Clicks {
    pub const NONE: Self = Self {
        at_ms: 0,
        x: 0,
        y: 0,
        count: 0,
    };

    /// A press at `(x, y)` at `now_ms`: 1 for a single click, 2 for the
    /// second press of a double click, 3 for a triple; a fourth starts over.
    pub fn press(&mut self, now_ms: u64, x: i32, y: i32) -> u8 {
        let near = (x - self.x).abs() <= CLICK_SLOP_PX && (y - self.y).abs() <= CLICK_SLOP_PX;
        let soon = now_ms.saturating_sub(self.at_ms) <= CLICK_GAP_MS;
        self.count = if self.count > 0 && near && soon {
            self.count % 3 + 1
        } else {
            1
        };
        (self.at_ms, self.x, self.y) = (now_ms, x, y);
        self.count
    }

    /// A drag or something else in between: the next press is a single click.
    pub fn reset(&mut self) {
        self.count = 0;
    }
}
