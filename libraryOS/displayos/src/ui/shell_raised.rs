//! An image over the windows that comes, stays and goes: the search, the
//! list of the windows, a card of the bar. It rises into its place while it
//! fades in, and fades out where it is.
//!
//! Whoever owns one draws it (`image`, `at`) and says at each step whether
//! it is wanted. While it stands still, nothing is done.

use crate::ui::compositor::set_carry_piece;
use crate::ui::shell::{self, Image, ShellCarryImageV1};

/// How long it takes to come and to go.
const COMES_MS: u64 = 150;
const GOES_MS: u64 = 90;

pub struct Raised {
    /// The slot of the compositor it is shown in.
    slot: usize,
    /// How far from its place it starts, in units: below it, or above it for
    /// less than none.
    from: i32,
    /// All of it, and where that goes on the screen.
    pub image: Image,
    pub at: (i32, i32),
    /// Since when it comes, or goes.
    since: u64,
    goes: bool,
    /// How much of it was last shown, of 256; 0 while it is not there.
    shown: u32,
    /// Where it was last shown.
    stood: (i32, i32),
    moves: bool,
}

/// How far something is on its way that takes `of` and began at `since`:
/// fast at first, and slowly into its place.
pub fn eased(since: u64, now: u64, of: u64) -> f32 {
    let t = (now.saturating_sub(since) as f32 / of.max(1) as f32).clamp(0.0, 1.0);
    let left = 1.0 - t;
    1.0 - left * left * left
}

impl Raised {
    pub const fn new(slot: usize, from: i32) -> Self {
        Self {
            slot,
            from,
            image: Image {
                w: 0,
                h: 0,
                px: alloc::vec::Vec::new(),
            },
            at: (0, 0),
            since: 0,
            goes: false,
            shown: 0,
            stood: (0, 0),
            moves: false,
        }
    }

    /// Whether any of it is on the screen.
    pub fn is_there(&self) -> bool {
        self.shown != 0
    }

    /// Whether it is on its way out, or not there: what it shows next is a
    /// new one.
    pub fn is_new(&self) -> bool {
        self.shown == 0 || self.goes
    }

    /// Whether it changes by itself.
    pub fn moves(&self) -> bool {
        self.moves
    }

    /// It is wanted from now on: it comes from as much of it as is still
    /// there.
    pub fn come(&mut self, now_ms: u64) {
        if !self.is_new() {
            return;
        }
        let still = libm::cbrtf(1.0 - self.shown.min(256) as f32 / 256.0);
        let been = ((1.0 - still) * COMES_MS as f32) as u64;
        self.since = now_ms.saturating_sub(been);
        self.goes = false;
    }

    /// Shows it as it is at this step; `anew` when the image or its place is
    /// another one than before.
    pub fn show(&mut self, now_ms: u64, motion: bool, anew: bool) {
        let there = if motion {
            eased(self.since, now_ms, COMES_MS)
        } else {
            1.0
        };
        self.moves = there < 1.0;
        self.set(there, anew);
    }

    /// It is not wanted. True once nothing of it is left.
    pub fn go(&mut self, now_ms: u64, motion: bool) -> bool {
        if self.shown == 0 {
            return true;
        }
        if !self.goes {
            self.goes = true;
            // From as much of it as had come.
            let gone = libm::cbrtf(self.shown.min(256) as f32 / 256.0);
            let been = ((1.0 - gone) * GOES_MS as f32) as u64;
            self.since = now_ms.saturating_sub(been);
        }
        let left = 1.0 - eased(self.since, now_ms, GOES_MS);
        if motion && left > 0.0 && !self.image.px.is_empty() {
            self.moves = true;
            self.set(left, false);
            return false;
        }
        self.goes = false;
        self.moves = false;
        self.shown = 0;
        self.image = Image::default();
        set_carry_piece(self.slot, None, None);
        true
    }

    fn set(&mut self, there: f32, anew: bool) {
        let share = libm::roundf(there * 256.0).max(1.0) as u32;
        let low = libm::roundf((1.0 - there) * shell::shell_scale().px(self.from) as f32) as i32;
        let place = (self.at.0, self.at.1 + low);
        if share == self.shown && !anew {
            if place != self.stood {
                // Only its place is another one.
                self.stood = place;
                set_carry_piece(self.slot, Some(place), None);
            }
            return;
        }
        let (w, h) = (self.image.w as i32, self.image.h as i32);
        let px = if share >= 256 {
            self.image.px.clone()
        } else {
            let thin = |px: &u32| shell::thinner(*px, share);
            self.image.px.iter().map(thin).collect()
        };
        self.shown = share;
        self.stood = place;
        let piece = ShellCarryImageV1 {
            w,
            h,
            pw: w,
            ph: h,
            border: 0,
            px,
        };
        set_carry_piece(self.slot, Some(place), Some(piece));
    }
}
