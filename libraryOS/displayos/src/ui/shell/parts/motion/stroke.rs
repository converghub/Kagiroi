//! A mark drawn stroke by stroke: the part of a path from its start to a
//! point that moves along it, as a pen would draw it.

/// The check mark of the design, as points in a box 16 units wide and high.
pub const CHECK: [(f32, f32); 3] = [(3.5, 8.5), (6.5, 11.5), (12.5, 4.5)];
/// A cross: two strokes, the first from the upper left, in the same box.
pub const CROSS: [[(f32, f32); 2]; 2] = [[(4.5, 4.5), (11.5, 11.5)], [(11.5, 4.5), (4.5, 11.5)]];

/// The length of a path through `points`.
pub fn length(points: &[(f32, f32)]) -> f32 {
    points
        .windows(2)
        .map(|pair| {
            let (dx, dy) = (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1);
            libm::sqrtf(dx * dx + dy * dy)
        })
        .sum()
}

/// The segments of the path through `points` from its start to `fraction`
/// of its length (clamped to 0.0..=1.0), into `out`; returns how many. The
/// last one ends where the pen is.
pub fn drawn(points: &[(f32, f32)], fraction: f32, out: &mut [((f32, f32), (f32, f32))]) -> usize {
    let mut left = length(points) * fraction.clamp(0.0, 1.0);
    let mut n = 0;
    for pair in points.windows(2) {
        if left <= 0.0 || n >= out.len() {
            break;
        }
        let (a, b) = (pair[0], pair[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = libm::sqrtf(dx * dx + dy * dy);
        if len <= 0.0 {
            continue;
        }
        let part = (left / len).min(1.0);
        out[n] = (a, (a.0 + dx * part, a.1 + dy * part));
        n += 1;
        left -= len;
    }
    n
}

/// How much of each of several strokes drawn one after the other is drawn
/// when `fraction` of all of them is: the strokes take turns by length.
pub fn turns(lengths: &[f32], fraction: f32, out: &mut [f32]) {
    let total: f32 = lengths.iter().sum();
    let mut left = total * fraction.clamp(0.0, 1.0);
    for (slot, len) in out.iter_mut().zip(lengths) {
        *slot = if *len <= 0.0 {
            1.0
        } else {
            (left / len).clamp(0.0, 1.0)
        };
        left -= len;
    }
}
