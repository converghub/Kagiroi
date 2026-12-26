//! Half-open damage rectangles for the CPU control queue. Splits assign
//! each input whole to one transfer. Both transfers precede the *same* flush.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    pub lo: [u32; 2],
    pub hi: [u32; 2],
}

impl Bounds {
    pub(super) const EMPTY: Self = Self {
        lo: [0; 2],
        hi: [0; 2],
    };
    fn valid(self) -> bool {
        self.lo[0] < self.hi[0] && self.lo[1] < self.hi[1]
    }
    fn include(self, other: Self) -> Self {
        Self {
            lo: [self.lo[0].min(other.lo[0]), self.lo[1].min(other.lo[1])],
            hi: [self.hi[0].max(other.hi[0]), self.hi[1].max(other.hi[1])],
        }
    }
    pub(super) fn bytes(self) -> u128 {
        4 * u128::from(self.hi[0] - self.lo[0]) * u128::from(self.hi[1] - self.lo[1])
    }
}

// For two disjoint boxes one projection separates them. Slide the
// separating line until it touches a high endpoint of the first group.
// Thus at most twice the number of inputs, regardless of pixel area.
fn split(items: &[Bounds], axis: usize, cut: u32) -> Option<[Bounds; 2]> {
    let mut sides: [Option<Bounds>; 2] = [None; 2];
    for &b in items {
        let side = if b.hi[axis] <= cut {
            0
        } else if cut <= b.lo[axis] {
            1
        } else {
            return None;
        };
        sides[side] = Some(sides[side].map_or(b, |a| a.include(b)));
    }
    Some([sides[0]?, sides[1]?])
}

/// Return two boxes only for a strict improvement over a single hull.
/// The fee is in byte-equivalents per *extra* transfer. The flush region
/// and charge do not depend on the split. Widen before multiplication.
pub(super) fn cheaper(items: &[Bounds], fee: u64) -> Option<[Bounds; 2]> {
    if items.len() < 2 || !items.iter().all(|b| b.valid()) {
        return None;
    }
    let mut best = items.iter().copied().reduce(Bounds::include)?.bytes();
    let fee = u128::from(fee);
    if best <= fee {
        return None;
    }
    let mut result = None;
    for axis in 0..2 {
        for b in items {
            if let Some(pair) = split(items, axis, b.hi[axis]) {
                let candidate = pair[0].bytes() + pair[1].bytes() + fee;
                if candidate < best {
                    best = candidate;
                    result = Some(pair);
                }
            }
        }
    }
    result
}

/// A false result is never a flush permit. Stage both pieces before
/// giving the device any DMA work. Each transfer must synchronously
/// establish its own fenced completion before the next submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Stage,
    Transfer,
}

pub(super) fn prepare<R: Copy>(parts: [R; 2], mut accept: impl FnMut(Step, R) -> bool) -> bool {
    [Step::Stage, Step::Transfer]
        .into_iter()
        .all(|phase| parts.into_iter().all(|r| accept(phase, r)))
}

/// Retain the whole damage after a failed transfer while the queue is
/// known. Never use the first successful rectangle as an independent
/// checkpoint. Unknown queue state goes to the lifecycle owner instead.
pub(super) fn pending<T: Copy>(asynchronous: bool, known: bool, damage: T) -> Option<T> {
    (asynchronous && known).then_some(damage)
}

/// The caller may under-report refreshed pixels (for instance a shadow
/// extending outwards). Validate the entire omitted area against the
/// last staging image before choosing partial transfers. Never compare
/// pitch padding or areas the old single transfer would not have read.
pub(super) fn gap_intact(
    full: Bounds,
    mut pair: [Bounds; 2],
    mut same: impl FnMut(u32, u32, u32) -> bool,
) -> bool {
    if pair[0].lo[0] > pair[1].lo[0] {
        pair.swap(0, 1);
    }
    for y in full.lo[1]..full.hi[1] {
        let mut x = full.lo[0];
        for r in pair {
            if r.lo[1] <= y && y < r.hi[1] {
                if x < r.lo[0] && !same(y, x, r.lo[0]) {
                    return false;
                }
                x = x.max(r.hi[0]);
            }
        }
        if x < full.hi[0] && !same(y, x, full.hi[0]) {
            return false;
        }
    }
    true
}

/// A deferred region may belong to a larger display mode.
pub(super) fn normalize(x: u32, y: u32, w: u32, h: u32, width: u32, height: u32) -> Bounds {
    let end = [x.saturating_add(w), y.saturating_add(h)];
    if w == 0 || h == 0 || w > width || h > height || x > width - w || y > height - h {
        return Bounds {
            lo: [0; 2],
            hi: [width, height],
        };
    }
    Bounds {
        lo: [x, y],
        hi: end,
    }
}

/// One ordinary transfer and its flush consume two strictly fresh fences.
/// The optional second payload needs one more before it can be attempted.
pub(super) fn budget(last: u64) -> Option<bool> {
    last.checked_add(2)?;
    Some(last.checked_add(3).is_some())
}
