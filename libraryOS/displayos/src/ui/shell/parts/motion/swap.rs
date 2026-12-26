//! A label that makes way for another: the old words go up and fade while
//! the new ones come up from below into their place. The box around them
//! takes the new width on the way. Without blur: the place and the strength
//! carry the change.

/// Where the two labels of a swap stand: how far each is below its place
/// (negative: above) and how strong it is, 0.0 to 1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swap {
    pub old_dy: f32,
    pub old_strength: f32,
    pub new_dy: f32,
    pub new_strength: f32,
}

/// The swap `t` (eased) of the way, for words that travel `travel`.
pub fn swap(t: f32, travel: f32) -> Swap {
    let t = t.clamp(0.0, 1.0);
    Swap {
        old_dy: -travel * t,
        old_strength: 1.0 - t,
        new_dy: travel * (1.0 - t),
        new_strength: t,
    }
}

/// The width of the box while it goes from `from` to `to`, `t` of the way.
pub fn width(from: i32, to: i32, t: f32) -> i32 {
    let t = t.clamp(0.0, 1.0);
    from + libm::roundf((to - from) as f32 * t) as i32
}
