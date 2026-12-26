//! Things that come one after another: rows of a list, letters of a word,
//! digits of a number. Each starts a fixed step after the one before and
//! then takes the same time as the others.

/// How far along item `index` is, `elapsed_ms` after the first one began:
/// 0.0 before it starts, 1.0 once it is there. Not eased.
pub fn stagger(elapsed_ms: u64, index: usize, step_ms: u64, length_ms: u64) -> f32 {
    let start = step_ms.saturating_mul(index as u64);
    if elapsed_ms < start {
        return 0.0;
    }
    super::progress(elapsed_ms - start, length_ms)
}

/// When the last of `count` items is there, after the first one began.
pub fn stagger_total(count: usize, step_ms: u64, length_ms: u64) -> u64 {
    step_ms.saturating_mul(count.saturating_sub(1) as u64) + length_ms
}

/// Where a thing that rises into its place stands `t` (eased) of the way:
/// how far below its place, for a rise of `distance`, and how strong it is.
pub fn rise(t: f32, distance: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (distance * (1.0 - t), t)
}
