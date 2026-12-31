//! How long the shell's movements take and how they ease: one set of
//! lengths for every part, so that a touch, a move and an arrival feel the
//! same wherever they happen.
//!
//! The lengths are steps of one scale: a part answers a touch in
//! `TOUCH_MS`, moves to a new place in `MOVE_MS`, shows up or settles in
//! `SHOW_MS`, and a window gathers or drifts away in `WINDOW_ENTER_MS` and
//! `WINDOW_LEAVE_MS`. `ease_out` starts fast and settles gently;
//! `ease_spring` overshoots a little and comes back, for what lands.
//!
//! These are lengths on the motion clock. With motion off nothing runs:
//! the parts show their final look at once.

/// A part answers a touch: the pointer comes near or presses.
pub const TOUCH_MS: u64 = 120;
/// A part moves to a new place.
pub const MOVE_MS: u64 = 220;
/// A part shows up, or settles where it landed.
pub const SHOW_MS: u64 = 320;
/// A window gathers from the grains.
pub const WINDOW_ENTER_MS: u64 = 640;
/// A window drifts away into the grains.
pub const WINDOW_LEAVE_MS: u64 = 560;
/// A window's own surface comes over its landed grains, or goes before
/// they leave; with motion off, the whole of a window's coming and going
/// is this plain fade.
pub const FADE_MS: u64 = 180;

// ---- the parts' motions (`parts/`) --------------------------------------
//
// The motions of the parts in `parts/`, in one place with the lengths
// above. A part takes its lengths from here; the pure motions in
// `parts/motion` take them as arguments, so that host tests can run them
// with exactly these values.

/// Rows, letters or digits that come one after another start this much
/// later than the one before (the digits of a ticker in the sample).
pub const STAGGER_MS: u64 = 45;
/// How far a row rises while it shows up (`SHOW_MS`), and how far a label
/// travels up while another takes its place (`MOVE_MS`), in pixels at the
/// look's normal text size. A part scales them with the text.
pub const RISE_PX: f32 = 7.0;
pub const SWAP_PX: f32 = 9.0;
/// The digits of a changing number roll to their new place in this time,
/// eased out, the rightmost first.
pub const TICKER_MS: u64 = 620;
/// The light passes over the words of what is still working once in this
/// time, at an even pace.
pub const SHEEN_MS: u64 = 1_700;
/// The eight rays of a working spinner go round once in this time; the
/// faintest ray keeps this share of the strongest's strength.
pub const RAYS_TURN_MS: u64 = 800;
pub const RAYS_FAINT: f32 = 0.18;
/// A running ring turns once in this time (`terminal::marks::SPIN_MS`).
pub const RING_TURN_MS: u64 = 700;
/// A mark is drawn stroke by stroke in this time, along `ease_spring`,
/// after the rays it replaces have begun to go (`terminal::marks::POP_MS`).
pub const STROKE_MS: u64 = 360;
pub const STROKE_DELAY_MS: u64 = 80;
/// A picture in grains goes over into another, a front of light crossing it
/// (`update_art.rs`).
pub const PICTURE_MS: u64 = 520;
/// A program that went in lights up on its stage, and its grains fly off to
/// make the save point.
pub const TURN_MS: u64 = 1_600;
/// A bar takes its new length in this time, along `ease_spring`.
pub const BAR_MS: u64 = 700;
/// The band that runs along the top of a card at work crosses it in this
/// time, again and again while the work lasts.
pub const BAND_MS: u64 = 1_100;
/// A spring: how hard it pulls toward where it is going (per second
/// squared, per unit away) and how hard it brakes (per second). Unlike the
/// curves above it keeps its speed when it is sent somewhere else on its
/// way, so a choice changed in mid-move carries on from where it is.
pub const SPRING_STIFFNESS: f32 = 230.0;
pub const SPRING_DAMPING: f32 = 21.0;
/// The longest step of the design's sample, which moved its spring a frame
/// at a time. The parts' spring is solved in closed form and needs no step;
/// the value stays here as the bound the sample was tuned at, and the host
/// tests compare the two at it.
pub const SPRING_FRAME_MAX_MS: u64 = 32;
/// A spring is at rest when it is this close to where it is going and this
/// slow (per second), in pixels: the sample's bounds. A spring that moves
/// in other units divides them by the pixels its unit is drawn as.
pub const SPRING_REST_PX: f32 = 0.05;
pub const SPRING_REST_PX_PER_S: f32 = 0.5;
/// A part's spring is drawn where it goes from the moment it stays closer
/// than this to it for good (`kit::spring_rest_ms`), in pixels. Its last
/// swings about where it goes are less than a pixel: drawn, they only flip
/// a pixel's place or a step of a color there and back, which reads as a
/// blink and not as a bounce (a knob's or a band's last swings).
pub const SPRING_SETTLE_PX: f32 = 1.0;

/// How long the pointer rests on a part before its name shows (a tooltip,
/// the name of a button that is only a sign), and before a card of what a
/// value is opens over it: a pointer that only passes flashes neither.
pub const NAME_DELAY_MS: u64 = 600;
pub const CARD_DELAY_MS: u64 = 450;
/// The colors of a ground that flows (the boot's ground, an empty view's)
/// go round once in this time: slow enough that it is never watched.
pub const FLOW_MS: u64 = 24_000;
/// A card that leans toward the pointer takes its lean in `TOUCH_MS`, and
/// leans at most this far, in pixels at the look's normal text size.
pub const LEAN_PX: f32 = 3.0;
/// How far a floating surface (a menu, a popover, a card) comes out of
/// what it opens from, in pixels at the look's normal text size.
pub const DRIFT_PX: f32 = 8.0;
/// The band of a span of days fills one day after another this far apart.
pub const DAY_FILL_MS: u64 = 14;

// Lengths that belong to one part and mean something of their own, kept
// where they are used and named there rather than folded into the four
// above (each would look different at another length):
// - `boot::SHELL_BOOT_ASSEMBLE_MS` (1600): the desktop assembling at boot.
// - `terminal::blink::BLINK_HALF_MS` (530) and `BLINK_FOR_MS`: the caret.
// - `terminal::marks::SPIN_MS` (700): one turn of the running ring;
//   `POP_MS` (360): a mark landing, as `.mk.ok` / `.mk.bad`.
// - `terminal::assist::MEND_MS` (700): how long a fixed word stays lit.
// - `panels::NOTICE_ARRIVE_MS` (700): a notice rolling into the bar;
//   `RIPPLE_MS` (900): the wave from a press.
// - `mac::PULSE_MS` (1600), `FILL_MS` (520), `TWINKLE_MS` (160),
//   `DRAIN_MS` (2000): the connection's beat, filling step, twinkle and
//   freshness line.
// - `toasts::SHELL_TOAST_LIFE_MS` (5000): a notice's card.

/// `cubic-bezier(.2, .8, .2, 1)`: fast at first, gently at rest.
pub fn ease_out(t: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// `cubic-bezier(.3, 1.5, .5, 1)`: past the end a little, then back.
pub fn ease_spring(t: f32) -> f32 {
    cubic_bezier(0.3, 1.5, 0.5, 1.0, t)
}

/// How far along a movement of `length_ms` is `elapsed_ms` into it, from
/// 0.0 to 1.0. A movement of no length is over.
pub fn progress(elapsed_ms: u64, length_ms: u64) -> f32 {
    if length_ms == 0 || elapsed_ms >= length_ms {
        1.0
    } else {
        elapsed_ms as f32 / length_ms as f32
    }
}

/// The CSS timing function with control points (`x1`, `y1`) and (`x2`,
/// `y2`) at time `t`: finds where the curve is `t` across and returns its
/// height there.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let curve = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // x(s) rises from 0 to 1 for control points inside [0, 1]: halving the
    // interval finds s to well under a pixel in a few steps.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    let mut s = t;
    for _ in 0..24 {
        let x = curve(x1, x2, s);
        if x < t {
            lo = s;
        } else {
            hi = s;
        }
        s = (lo + hi) * 0.5;
    }
    curve(y1, y2, s)
}
