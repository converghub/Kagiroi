//! A spring: a position that is pulled toward where it is going and braked
//! by its own speed. Unlike an eased curve it has a speed at every moment,
//! so when it is sent somewhere else on its way it carries on from where it
//! stands at the speed it has, without a jump or a stop.
//!
//! The spring is solved in closed form: `Spring` records where it stood, how
//! fast it went and where it was going at one moment, and where it is at any
//! later moment follows from that alone. So it stands at the same place at
//! the same time however often, or seldom, frames ask for it; a frame that
//! comes late shows where it is by then.

/// How hard a spring pulls toward where it is going, per second squared and
/// per unit away (`stiffness`), and how hard it brakes, per second
/// (`damping`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringParams {
    pub stiffness: f32,
    pub damping: f32,
}

/// A spring that was set going at `at_ms`: it stood at `from` with `speed`
/// (units per second) and goes to `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub from: f32,
    pub speed: f32,
    pub to: f32,
    pub at_ms: u64,
}

impl Spring {
    /// A spring standing still at `at`.
    pub const fn at_rest(at: f32) -> Self {
        Self {
            from: at,
            speed: 0.0,
            to: at,
            at_ms: 0,
        }
    }

    /// Where it stands and how fast it goes (units per second) at `now_ms`.
    /// Before it was set going it stands where it started.
    pub fn state(&self, p: SpringParams, now_ms: u64) -> (f32, f32) {
        let t = now_ms.saturating_sub(self.at_ms) as f64 / 1000.0;
        let (y, v) = solve(
            f64::from(p.stiffness),
            f64::from(p.damping),
            f64::from(self.from - self.to),
            f64::from(self.speed),
            t,
        );
        (self.to + y as f32, v as f32)
    }

    /// Where it stands at `now_ms`.
    pub fn position(&self, p: SpringParams, now_ms: u64) -> f32 {
        self.state(p, now_ms).0
    }

    /// Sent to `to` at `now_ms`: from where it stands then, at the speed it
    /// has then.
    pub fn retarget(&self, p: SpringParams, to: f32, now_ms: u64) -> Self {
        let (from, speed) = self.state(p, now_ms.max(self.at_ms));
        Self {
            from,
            speed,
            to,
            at_ms: now_ms.max(self.at_ms),
        }
    }

    /// True from the moment it comes to rest (`rest_ms`: within `near` of
    /// where it is going and slower than `slow` per second) on, for good.
    /// A test of each moment alone turns true and false again as the
    /// spring swings through where it goes, and a part that draws it where
    /// it goes while it rests would flip between the two (a blink).
    pub fn resting(&self, p: SpringParams, now_ms: u64, near: f32, slow: f32) -> bool {
        now_ms >= self.rest_ms(p, near, slow, REST_LIMIT_MS)
    }

    /// True when at `now_ms` alone it is within `near` of where it is
    /// going and slower than `slow` per second.
    fn close(&self, p: SpringParams, now_ms: u64, near: f32, slow: f32) -> bool {
        let (at, speed) = self.state(p, now_ms);
        libm::fabsf(at - self.to) < near && libm::fabsf(speed) < slow
    }

    /// Where it stands at `now_ms` and whether it rests there: once it has
    /// come to rest (`rest_ms`, within `near` and slower than `slow`), it
    /// stands exactly where it went. A spring drawn at rest then looks the
    /// same at every later moment, as it does with motion off, and no part
    /// of a pixel is left over from the frame it came to rest in.
    pub fn settled(
        &self,
        p: SpringParams,
        now_ms: u64,
        near: f32,
        slow: f32,
        limit_ms: u64,
    ) -> (f32, bool) {
        if now_ms >= self.rest_ms(p, near, slow, limit_ms) {
            (self.to, true)
        } else {
            (self.position(p, now_ms), false)
        }
    }

    /// When it comes to rest, to the millisecond, looked for from its start
    /// on and at most `limit_ms` after it.
    pub fn rest_ms(&self, p: SpringParams, near: f32, slow: f32, limit_ms: u64) -> u64 {
        // The spring is close and slow for good once its envelope is: look
        // in steps, then back to the first millisecond.
        let mut t = 0;
        while t < limit_ms && !self.close(p, self.at_ms + t, near, slow) {
            t += 16;
        }
        let t = t.min(limit_ms);
        let mut first = t.saturating_sub(16);
        while first < t && !self.close(p, self.at_ms + first, near, slow) {
            first += 1;
        }
        self.at_ms + first
    }

    /// When it comes closer than `within` to where it goes for good, to
    /// the millisecond, looked for from its start on and at most
    /// `limit_ms` after it: from then on it is never `within` away again,
    /// however it swings.
    ///
    /// A spring is braked and never pushed, so its energy (of its speed
    /// and of how far it is from where it goes) only falls. Once that
    /// energy could not carry it `within` away, it never is again: from
    /// there the last moment it was that far is looked for back.
    pub fn settles_ms(&self, p: SpringParams, within: f32, limit_ms: u64) -> u64 {
        if p.stiffness <= 0.0 || p.damping < 0.0 {
            // Without a pull it may not get there: rest as `rest_ms` says.
            return self.rest_ms(p, within, within, limit_ms);
        }
        let k = p.stiffness;
        let away = |t: u64| {
            let (at, _) = self.state(p, self.at_ms + t);
            libm::fabsf(at - self.to)
        };
        let calm = |t: u64| {
            let (at, speed) = self.state(p, self.at_ms + t);
            let y = at - self.to;
            speed * speed / k + y * y < within * within
        };
        let mut safe = 0;
        while safe < limit_ms && !calm(safe) {
            safe += 4;
        }
        let safe = safe.min(limit_ms);
        // Back from there to the last moment it was `within` away.
        let mut t = safe;
        while t > 0 && away(t) < within {
            t = t.saturating_sub(2);
        }
        if away(t) < within {
            return self.at_ms;
        }
        let mut last = t;
        for later in t + 1..(t + 2).min(safe) {
            if away(later) >= within {
                last = later;
            }
        }
        self.at_ms + last + 1
    }
}

/// The longest a spring is looked at for its rest (`Spring::resting`): one
/// still on its way then is taken to rest.
pub const REST_LIMIT_MS: u64 = 4_000;

/// `y'' + c y' + k y = 0` from `y(0) = y0`, `y'(0) = v0`: `(y(t), y'(t))`.
fn solve(k: f64, c: f64, y0: f64, v0: f64, t: f64) -> (f64, f64) {
    if t <= 0.0 {
        return (y0, v0);
    }
    if k <= 0.0 {
        // No pull: it only slows down.
        if c <= 0.0 {
            return (y0 + v0 * t, v0);
        }
        let e = libm::exp(-c * t);
        return (y0 + v0 * (1.0 - e) / c, v0 * e);
    }
    let a = c / 2.0;
    let disc = a * a - k;
    if disc < -1e-9 {
        // It swings past where it goes and back, less each time.
        let w = libm::sqrt(-disc);
        let (b0, b1) = (y0, (v0 + a * y0) / w);
        let (e, cs, sn) = (libm::exp(-a * t), libm::cos(w * t), libm::sin(w * t));
        let y = e * (b0 * cs + b1 * sn);
        let v = e * ((b1 * w - a * b0) * cs - (b0 * w + a * b1) * sn);
        (y, v)
    } else if disc > 1e-9 {
        // It creeps there without passing it.
        let s = libm::sqrt(disc);
        let (r1, r2) = (-a + s, -a - s);
        let c1 = (v0 - r2 * y0) / (r1 - r2);
        let c2 = y0 - c1;
        let (e1, e2) = (libm::exp(r1 * t), libm::exp(r2 * t));
        (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
    } else {
        let e = libm::exp(-a * t);
        let b = v0 + a * y0;
        ((y0 + b * t) * e, (b - a * (y0 + b * t)) * e)
    }
}
