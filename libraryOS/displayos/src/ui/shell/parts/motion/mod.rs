//! The motions of the parts as plain arithmetic: a spring that can be sent
//! elsewhere on its way, rows that come one after another, a label that
//! makes way for another, the digits of a changing number, the light that
//! passes over the words of what is still working, a mark drawn stroke by
//! stroke and a spinner's rays.
//!
//! Pure: nothing here reads a clock, draws or knows the shell. Times come in
//! as milliseconds since a motion began, lengths and curves as arguments
//! (the values are `shell::motion`'s), so host tests include this module by
//! path (`tests/support/parts_motion_tests.rs`, in the
//! `dawn_zero_contract_tests` target) and run it with exactly the values
//! the parts use.
//!
//! None of these blurs. Blur is not drawn on the CPU; a motion says what it
//! means with where a thing stands and how strong it is.

pub mod sheen;
pub mod spin;
pub mod spring;
pub mod stagger;
pub mod stroke;
pub mod swap;
pub mod ticker;

/// How far along a motion of `length_ms` is `elapsed_ms` into it, from 0.0
/// to 1.0. A motion of no length is over.
pub fn progress(elapsed_ms: u64, length_ms: u64) -> f32 {
    if length_ms == 0 || elapsed_ms >= length_ms {
        1.0
    } else {
        elapsed_ms as f32 / length_ms as f32
    }
}

/// `a` to `b`, `t` of the way (not clamped: a spring's overshoot carries).
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
