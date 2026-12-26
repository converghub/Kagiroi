//! The light that passes over the words of what is still working. It
//! crosses the words from left to right at an even pace, then waits off to
//! the right side for a while before it comes again: the words read as
//! busy without anything else moving.
//!
//! The band is as wide as a part of the words, so short and long labels
//! look alike: it is brightest in its middle and fades to nothing at
//! `HALF` of the words' width either side.

/// Half the band's width, as a part of the words' width.
pub const HALF: f32 = 0.288;
/// Where the middle of the band starts and ends its pass, as parts of the
/// words' width: off to the left, and off to the right with the wait after
/// it.
pub const FROM: f32 = -0.48;
pub const TO: f32 = 2.88;

/// Where the middle of the band stands over words `width` wide,
/// `elapsed_ms` into the light's passing, which comes once every
/// `period_ms`: from the words' left.
pub fn center(width: f32, elapsed_ms: u64, period_ms: u64) -> f32 {
    let phase = if period_ms == 0 {
        0.0
    } else {
        (elapsed_ms % period_ms) as f32 / period_ms as f32
    };
    width * (FROM + (TO - FROM) * phase)
}

/// How strong the light is at `x` (from the words' left) with its middle at
/// `center`, over words `width` wide: 1.0 in the middle, 0.0 outside the
/// band.
pub fn strength(x: f32, center: f32, width: f32) -> f32 {
    let half = (width * HALF).max(1.0);
    (1.0 - libm::fabsf(x - center) / half).clamp(0.0, 1.0)
}

/// True while some of the band lies over the words.
pub fn over(center: f32, width: f32) -> bool {
    let half = width * HALF;
    center + half > 0.0 && center - half < width
}
