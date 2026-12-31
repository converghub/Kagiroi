//! What a calendar says of a day: its month as rows of weeks, the days
//! nobody works in Japan, and the moon.
//!
//! Days are counted from 1970-01-01 in the time of the place, as
//! [`format::civil`] takes them. Nothing here is looked up: the moon follows
//! the mean lunation with its largest terms (a few minutes off, for some
//! centuries around now), and the days off follow the law as it stands.

use super::dots;
use super::format::{self, day_of};
use super::paint::{self, Rgb, Surface};

/// Seconds of a day.
const DAY_S: i64 = 86_400;
/// From one new moon to the next, in days.
const LUNATION: f64 = 29.530_588_861;

/// The weekday of a day, 0 being Sunday.
pub(super) const fn weekday(day: u64) -> u8 {
    // 1970-01-01 was a Thursday.
    ((day + 4) % 7) as u8
}

/// A month of a year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Month {
    pub(super) year: u64,
    pub(super) month: u8,
}

impl Month {
    /// The month `day` lies in.
    pub(super) fn of(day: u64) -> Self {
        let (year, month, _) = format::civil(day);
        Self { year, month }
    }

    /// So many months later, or earlier. Not before 1971: days are counted
    /// from 1970, and the first row of a month begins before it.
    pub(super) fn later(self, by: i16) -> Self {
        let at = (self.year as i64 * 12 + i64::from(self.month) - 1 + i64::from(by)).max(1971 * 12);
        Self {
            year: (at / 12) as u64,
            month: (at % 12) as u8 + 1,
        }
    }

    pub(super) fn first(self) -> u64 {
        day_of(self.year, u64::from(self.month), 1)
    }

    pub(super) fn days(self) -> u8 {
        (self.later(1).first() - self.first()) as u8
    }

    /// The Sunday its first row of days begins with, and how many rows it
    /// takes.
    pub(super) fn rows(self) -> (u64, u8) {
        let lead = weekday(self.first());
        (
            self.first().saturating_sub(u64::from(lead)),
            (lead + self.days()).div_ceil(7),
        )
    }
}

// ---- days off ---------------------------------------------------------------

/// The day of the `nth` Monday of a month.
fn monday(year: u64, m: u8, nth: u8) -> u8 {
    let first = weekday(day_of(year, u64::from(m), 1));
    1 + (8 - first) % 7 + (nth - 1) * 7
}

/// The day of March, or of September, on which day and night are as long.
/// Good from 1980 to 2099.
fn equinox(year: u64, autumn: bool) -> u8 {
    let gone = year as f64 - 1980.0;
    let base = if autumn { 23.2488 } else { 20.8431 };
    libm::floor(base + 0.242_194 * gone - libm::floor(gone / 4.0)) as u8
}

/// What day off the law names for a day, not looking at the days beside it.
fn named(year: u64, m: u8, d: u8) -> Option<&'static str> {
    Some(match (m, d) {
        (1, 1) => "元日",
        (1, d) if d == monday(year, 1, 2) => "成人の日",
        (2, 11) => "建国記念の日",
        (2, 23) => "天皇誕生日",
        (3, d) if d == equinox(year, false) => "春分の日",
        (4, 29) => "昭和の日",
        (5, 3) => "憲法記念日",
        (5, 4) => "みどりの日",
        (5, 5) => "こどもの日",
        (7, d) if d == monday(year, 7, 3) => "海の日",
        (8, 11) => "山の日",
        (9, d) if d == monday(year, 9, 3) => "敬老の日",
        (9, d) if d == equinox(year, true) => "秋分の日",
        (10, d) if d == monday(year, 10, 2) => "スポーツの日",
        (11, 3) => "文化の日",
        (11, 23) => "勤労感謝の日",
        _ => return None,
    })
}

/// The day off a day is in Japan, from 2022 on; `None` for any other day.
pub(super) fn day_off(day: u64) -> Option<&'static str> {
    let own = |day: u64| {
        let (year, m, d) = format::civil(day);
        (2022..=2099)
            .contains(&year)
            .then(|| named(year, m, d))
            .flatten()
    };
    if let Some(name) = own(day) {
        return Some(name);
    }
    // One that falls on a Sunday is given back on the next day that is none.
    let mut before = day;
    while before > 0 && own(before - 1).is_some() {
        before -= 1;
        if weekday(before) == 0 {
            return Some("振替休日");
        }
    }
    // A day between two of them is one too.
    (day > 0 && weekday(day) != 0 && own(day - 1).is_some() && own(day + 1).is_some())
        .then_some("国民の休日")
}

/// The next day off after `day`, within half a year.
pub(super) fn next_day_off(day: u64) -> Option<(u64, &'static str)> {
    (day + 1..day + 184).find_map(|day| Some((day, day_off(day)?)))
}

// ---- the moon ----------------------------------------------------------------

/// When the moon was new (`half` 0) or full (`half` 1) in lunation `k`, in
/// seconds since 1970, UTC. Lunation 0 began on 2000-01-06.
fn turn(k: i64, half: i64) -> i64 {
    let k = k as f64 + half as f64 * 0.5;
    let t = k / 1236.85;
    let wave = |start: f64, step: f64| {
        let degrees = start + step * k;
        (degrees - 360.0 * libm::floor(degrees / 360.0)) * core::f64::consts::PI / 180.0
    };
    // Where the sun and the moon stand on their own ways, and the moon's
    // distance from the node.
    let sun = wave(2.5534, 29.105_356_70);
    let moon = wave(201.5643, 385.816_935_28);
    let node = wave(160.7108, 390.670_502_84);
    let round = 1.0 - 0.002_516 * t;
    let terms = if half == 0 {
        [-0.407_20, 0.172_41, 0.016_08, 0.010_39, 0.007_39]
    } else {
        [-0.406_14, 0.173_02, 0.016_14, 0.010_43, 0.007_34]
    };
    let days = 2_451_550.097_66
        + LUNATION * k
        + 0.000_154_37 * t * t
        + terms[0] * libm::sin(moon)
        + terms[1] * round * libm::sin(sun)
        + terms[2] * libm::sin(2.0 * moon)
        + terms[3] * libm::sin(2.0 * node)
        + terms[4] * round * libm::sin(moon - sun);
    libm::round((days - 2_440_587.5) * DAY_S as f64) as i64
}

/// The moon at a time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Moon {
    /// Days since it was new.
    pub(super) age: f32,
    /// How far it is through its month: 0 new, 0.5 full, 1 new again.
    pub(super) through: f32,
    /// Whether what comes next is the full moon, else the new one; and
    /// when, in seconds since 1970.
    pub(super) fills: bool,
    pub(super) next_s: u64,
}

impl Moon {
    pub(super) fn at(wall_s: u64) -> Self {
        let now = wall_s as i64;
        // The mean lunation is at most a day off: look at the ones around.
        let near = libm::floor((now - 947_182_440) as f64 / (LUNATION * DAY_S as f64)) as i64;
        let k = (near - 1..=near + 1)
            .rev()
            .find(|k| turn(*k, 0) <= now)
            .unwrap_or(near - 1);
        let (new, full, next) = (turn(k, 0), turn(k, 1), turn(k + 1, 0));
        let fills = now < full;
        let through = if fills {
            0.5 * (now - new) as f32 / (full - new).max(1) as f32
        } else {
            0.5 + 0.5 * (now - full) as f32 / (next - full).max(1) as f32
        };
        Self {
            age: (now - new) as f32 / DAY_S as f32,
            through: through.clamp(0.0, 1.0),
            fills,
            next_s: if fills { full } else { next }.max(0) as u64,
        }
    }

    /// What a person calls it.
    pub(super) fn name(&self) -> &'static str {
        // Its days as they are counted, the day it is new being the first.
        match self.age as u8 {
            0 => "新月",
            1..=2 => "三日月",
            3..=5 => "細い月",
            6..=8 => "上弦の月",
            9..=12 => "満ちていく月",
            13..=15 => "満月",
            16..=20 => "欠けていく月",
            21..=23 => "下弦の月",
            24..=27 => "細くなる月",
            _ => "新月の前",
        }
    }

    /// Where the light of a row of its disc begins and ends, both in parts
    /// of the disc's half width there: from -1 at the left to 1 at the
    /// right. As it is seen from the northern half of the world.
    pub(super) fn lit(&self) -> (f32, f32) {
        let edge = libm::cosf(self.through * 2.0 * core::f32::consts::PI);
        if self.through < 0.5 {
            (edge, 1.0)
        } else {
            (-1.0, -edge)
        }
    }

    /// The moon in grains around (`cx`, `cy`), `radius` large: its lit part
    /// bright, the rest as it is seen in the light of the earth.
    pub(super) fn draw(&self, surface: &mut Surface<'_>, (cx, cy): (f32, f32), radius: f32) {
        const NIGHT: Rgb = [0x10, 0x13, 0x26];
        const LIT: Rgb = [0xFB, 0xF3, 0xDC];
        const DARK: Rgb = [0x6C, 0x78, 0xA8];
        const ROW: f32 = 0.866;
        paint::fill_circle(surface, cx, cy, radius + 2.0, NIGHT, 255);
        let pitch = (radius / 8.5).max(1.6);
        let (from, to) = self.lit();
        let rows = (radius / (pitch * ROW)) as i32;
        for row in -rows..=rows {
            let y = row as f32 * pitch * ROW;
            let half = libm::sqrtf((radius * radius - y * y).max(0.0));
            let cols = (half / pitch) as i32 + 1;
            for col in -cols..=cols {
                let x = (col as f32 + if row % 2 == 0 { 0.0 } else { 0.5 }) * pitch;
                if libm::fabsf(x) > half {
                    continue;
                }
                // The line between day and night is soft, a grain wide.
                let along = x / half.max(0.1);
                let soft = pitch / half.max(pitch);
                let lit = dots::clamp01((along - from) / soft + 0.5)
                    * dots::clamp01((to - along) / soft + 0.5);
                // Its seas are darker, and always the same ones.
                let sea = libm::sinf(x * 0.42 + 0.9) * libm::cosf(y * 0.36 - 0.5);
                let plain = 1.0 - 0.34 * dots::clamp01(sea * 1.4 - 0.2);
                dots::grain(
                    surface,
                    cx + x,
                    cy + y,
                    pitch * (0.26 + 0.24 * lit * plain),
                    paint::mix(DARK, LIT, lit * plain),
                    0.3 + 0.7 * lit,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_counted_there_and_back_is_the_same() {
        for day in (0..60_000).step_by(17) {
            let (year, m, d) = format::civil(day);
            assert_eq!(
                day_of(year, u64::from(m), u64::from(d)),
                day,
                "{year}-{m}-{d}"
            );
        }
        // 2026-12-30 is a Wednesday.
        assert_eq!(weekday(day_of(2026, 12, 30)), 3);
    }

    #[test]
    fn a_month_begins_with_a_sunday_and_holds_all_its_days() {
        for by in -40..90 {
            let month = Month {
                year: 2026,
                month: 12,
            }
            .later(by);
            let (from, rows) = month.rows();
            assert_eq!(weekday(from), 0);
            assert!(from <= month.first());
            assert!((4..=6).contains(&rows), "{month:?}: {rows}");
            let last = month.first() + u64::from(month.days()) - 1;
            assert!(last < from + u64::from(rows) * 7, "{month:?}");
            assert!(last >= from + u64::from(rows - 1) * 7, "{month:?}");
            assert_eq!(Month::of(last), month);
        }
        let of = |year, month| Month { year, month }.days();
        assert_eq!((of(2027, 2), of(2028, 2), of(2026, 12)), (28, 29, 31));
    }

    /// The days off of two years as the government lists them.
    #[test]
    fn the_days_off_are_those_of_the_law() {
        let all = |year: u64| -> Vec<(u8, u8, &str)> {
            (day_of(year, 1, 1)..day_of(year + 1, 1, 1))
                .filter_map(|day| {
                    let (_, m, d) = format::civil(day);
                    Some((m, d, day_off(day)?))
                })
                .collect()
        };
        assert_eq!(
            all(2026),
            [
                (1, 1, "元日"),
                (1, 12, "成人の日"),
                (2, 11, "建国記念の日"),
                (2, 23, "天皇誕生日"),
                (3, 20, "春分の日"),
                (4, 29, "昭和の日"),
                (5, 3, "憲法記念日"),
                (5, 4, "みどりの日"),
                (5, 5, "こどもの日"),
                (5, 6, "振替休日"),
                (7, 20, "海の日"),
                (8, 11, "山の日"),
                (9, 21, "敬老の日"),
                (9, 22, "国民の休日"),
                (9, 23, "秋分の日"),
                (10, 12, "スポーツの日"),
                (11, 3, "文化の日"),
                (11, 23, "勤労感謝の日"),
            ]
        );
        assert_eq!(
            all(2027),
            [
                (1, 1, "元日"),
                (1, 11, "成人の日"),
                (2, 11, "建国記念の日"),
                (2, 23, "天皇誕生日"),
                (3, 21, "春分の日"),
                (3, 22, "振替休日"),
                (4, 29, "昭和の日"),
                (5, 3, "憲法記念日"),
                (5, 4, "みどりの日"),
                (5, 5, "こどもの日"),
                (7, 19, "海の日"),
                (8, 11, "山の日"),
                (9, 20, "敬老の日"),
                (9, 23, "秋分の日"),
                (10, 11, "スポーツの日"),
                (11, 3, "文化の日"),
                (11, 23, "勤労感謝の日"),
            ]
        );
        assert_eq!(
            next_day_off(day_of(2026, 12, 30)),
            Some((day_of(2027, 1, 1), "元日"))
        );
    }

    /// Eclipses fix the moon's turns to the minute: the sun's of 2026-08-12
    /// was at the new moon of 17:37 UTC, the moon's of 2026-03-03 at the
    /// full moon of 11:38 UTC.
    #[test]
    fn the_moon_turns_when_the_sky_says_so() {
        const NEW_S: u64 = 1_786_556_220;
        const FULL_S: u64 = 1_772_537_880;
        let new = Moon::at(NEW_S - 3 * 86_400);
        assert!(!new.fills);
        assert!(new.next_s.abs_diff(NEW_S) < 900, "{new:?}");
        let full = Moon::at(FULL_S - 3 * 86_400);
        assert!(full.fills);
        assert!(full.next_s.abs_diff(FULL_S) < 900, "{full:?}");
        assert_eq!(Moon::at(FULL_S + 60).name(), "満月");
        assert_eq!(Moon::at(NEW_S + 900).name(), "新月");
    }

    #[test]
    fn the_moon_goes_through_its_month_without_a_jump() {
        let mut last: Option<Moon> = None;
        for hour in 0..24 * 90 {
            let moon = Moon::at(1_798_000_000 + hour * 3600);
            assert!((0.0..=30.0).contains(&moon.age), "{moon:?}");
            let (from, to) = moon.lit();
            assert!(from <= to + 1e-3 && from >= -1.0 && to <= 1.0, "{moon:?}");
            assert!(moon.next_s >= 1_798_000_000 + hour * 3600);
            if let Some(last) = last {
                let step = moon.through - last.through;
                assert!(
                    (0.0..0.002).contains(&step) || step < -0.99,
                    "{last:?} {moon:?}"
                );
            }
            last = Some(moon);
        }
    }
}
