//! A working spinner: eight rays round a center, the strongest going round
//! and each fading behind it; and a ring whose bright arc goes round. They
//! turn only while there is work, and give way to a mark when it ends.

/// Rays round a spinner.
pub const RAYS: usize = 8;

/// How strong ray `index` (clockwise from the top) is `elapsed_ms` into the
/// turning: the strongest goes round once every `turn_ms`, and a ray fades
/// at an even pace to `faint` until the strongest comes round again.
pub fn ray_strength(index: usize, elapsed_ms: u64, turn_ms: u64, faint: f32) -> f32 {
    if turn_ms == 0 {
        return 1.0;
    }
    // Ray `index` was strongest when the head passed it: `index / RAYS` of
    // a turn after each turn began.
    let turn = turn_ms as f32;
    let t = (elapsed_ms % turn_ms) as f32 / turn;
    let behind = t - index as f32 / RAYS as f32;
    let since = behind - libm::floorf(behind);
    1.0 - (1.0 - faint) * since
}

/// The rays of a spinner at rest: strongest at the top, fading clockwise,
/// as one frame of the turning.
pub fn ray_strength_at_rest(index: usize, faint: f32) -> f32 {
    let since = (RAYS - index % RAYS) % RAYS;
    1.0 - (1.0 - faint) * since as f32 / RAYS as f32
}

/// The rays as they go when the work ends, `t` (eased) of the way: how
/// large they are, how far they have turned (radians) and how strong.
pub fn rays_leaving(t: f32) -> (f32, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    (1.0 - 0.7 * t, core::f32::consts::FRAC_PI_2 * t, 1.0 - t)
}

/// Where the bright arc of a ring is `elapsed_ms` into its turning, as an
/// angle clockwise from the top, in radians.
pub fn ring_angle(elapsed_ms: u64, turn_ms: u64) -> f32 {
    if turn_ms == 0 {
        return 0.0;
    }
    (elapsed_ms % turn_ms) as f32 / turn_ms as f32 * core::f32::consts::TAU
}
