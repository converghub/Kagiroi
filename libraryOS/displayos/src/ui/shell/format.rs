//! Fixed-capacity text for values the shell prints. No allocation.

extern crate alloc;

use core::fmt;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ShellText {
    buf: [u8; 80],
    len: u8,
}

impl ShellText {
    pub(super) const EMPTY: Self = Self {
        buf: [0; 80],
        len: 0,
    };

    pub(super) fn as_str(&self) -> &str {
        // A write that hits the capacity may stop inside a multi-byte
        // character; show the valid prefix instead of nothing.
        let bytes = &self.buf[..self.len as usize];
        match core::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
        }
    }
}

impl fmt::Debug for ShellText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Write for ShellText {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let used = self.len as usize;
        let n = bytes.len().min(self.buf.len() - used);
        #[cfg(test)]
        if n < bytes.len() {
            super::paint::note_short(s);
        }
        self.buf[used..used + n].copy_from_slice(&bytes[..n]);
        self.len = (used + n) as u8;
        Ok(())
    }
}

pub(super) fn text(args: fmt::Arguments<'_>) -> ShellText {
    let mut out = ShellText::EMPTY;
    let _ = fmt::Write::write_fmt(&mut out, args);
    out
}

/// A name before the words that go on after it: a blank stands between them
/// only where the name ends in a letter or a digit that is not Japanese.
pub(super) struct Named<'a>(pub &'a str);

impl fmt::Display for Named<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)?;
        if self.0.ends_with(|last: char| last.is_ascii_graphic()) {
            f.write_str(" ")?;
        }
        Ok(())
    }
}

pub(super) fn plain(s: &str) -> ShellText {
    text(format_args!("{s}"))
}

/// "999", "48.2k", "1.8M".
pub(super) fn compact(v: u64) -> ShellText {
    if v < 1_000 {
        text(format_args!("{v}"))
    } else if v < 1_000_000 {
        text(format_args!("{}.{}k", v / 1_000, (v % 1_000) / 100))
    } else {
        text(format_args!(
            "{}.{}M",
            v / 1_000_000,
            (v % 1_000_000) / 100_000
        ))
    }
}

/// `compact` with a sign: "-48.2k".
pub(super) fn compact_signed(v: i64) -> ShellText {
    if v < 0 {
        text(format_args!("-{}", compact(v.unsigned_abs()).as_str()))
    } else {
        compact(v as u64)
    }
}

/// Frame durations read naturally at both scales: "840 µs" below a
/// millisecond, "4.2 ms" above.
pub(super) fn duration_us(us: u32) -> (ShellText, &'static str) {
    if us < 1000 {
        (text(format_args!("{us}")), "\u{b5}s")
    } else {
        (
            text(format_args!("{}.{}", us / 1000, (us % 1000) / 100)),
            "ms",
        )
    }
}

/// "00:12:34"; hours saturate at 99.
pub(super) fn uptime(ms: u64) -> ShellText {
    let s = ms / 1000;
    text(format_args!(
        "{:02}:{:02}:{:02}",
        (s / 3600).min(99),
        (s / 60) % 60,
        s % 60
    ))
}

/// Milliseconds since power on as "2.31 s".
pub(super) fn seconds(ms: u64) -> ShellText {
    text(format_args!("{}.{:02} s", ms / 1000, (ms % 1000) / 10))
}

/// Seconds since the Unix epoch, moved by the desktop's offset from UTC.
/// Before the epoch there is no time to show: it stops at zero.
pub(super) fn local_seconds(wall_clock_s: u64, utc_offset_min: i16) -> u64 {
    wall_clock_s.saturating_add_signed(i64::from(utc_offset_min) * 60)
}

/// A wall clock, already moved to the desktop's offset, as "09:41".
pub(super) fn clock_hm(local_s: u64) -> ShellText {
    text(format_args!(
        "{:02}:{:02}",
        (local_s / 3600) % 24,
        (local_s / 60) % 60
    ))
}

/// What the clock calls an offset from UTC: "UTC", "JST", or "+05:30".
pub(super) fn zone(utc_offset_min: i16) -> ShellText {
    match utc_offset_min {
        0 => plain("UTC"),
        540 => plain("JST"),
        _ => offset(utc_offset_min),
    }
}

/// An offset from UTC as the composition's text has it: "+09:00".
pub(super) fn offset(utc_offset_min: i16) -> ShellText {
    let (sign, minutes) = if utc_offset_min < 0 {
        ('-', utc_offset_min.unsigned_abs())
    } else {
        ('+', utc_offset_min.unsigned_abs())
    };
    text(format_args!(
        "{sign}{:02}:{:02}",
        minutes / 60,
        minutes % 60
    ))
}

/// The date a number of whole days after 1970-01-01 falls on: year, month,
/// day. Counts in years that start in March, so that the leap day is the
/// last day of one.
pub(super) fn civil(days: u64) -> (u64, u8, u8) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month as u8, day as u8)
}

/// The day after 1970-01-01 a date is: [`civil`] the other way.
pub(super) fn day_of(year: u64, month: u64, day: u64) -> u64 {
    let year = year - u64::from(month <= 2);
    let (era, year_of_era) = (year / 400, year % 400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `text` with every version that is the time it was made at, as the Mac's
/// tool names what it builds (`20261223.023552`, in UTC), as that time on the
/// desktop's clock: "11:35:52 の版", or with the day when that was not today.
/// `None` when there is none in it.
pub fn shell_version_times(
    text: &str,
    wall_clock_s: u64,
    utc_offset_min: i16,
) -> Option<alloc::string::String> {
    const LONG: usize = "20261223.023552".len();
    let bytes = text.as_bytes();
    let number = |at: usize, digits: usize| -> Option<u64> {
        let part = bytes.get(at..at + digits)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |n, b| n * 10 + u64::from(b - b'0')))
    };
    let made_at = |at: usize| -> Option<u64> {
        let edge = |at: usize| !bytes.get(at).is_some_and(u8::is_ascii_digit);
        if (at > 0 && !edge(at - 1)) || !edge(at + LONG) || bytes.get(at + 8) != Some(&b'.') {
            return None;
        }
        let (year, month, day) = (number(at, 4)?, number(at + 4, 2)?, number(at + 6, 2)?);
        let (h, m, s) = (number(at + 9, 2)?, number(at + 11, 2)?, number(at + 13, 2)?);
        ((1970..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=31).contains(&day)
            && h < 24
            && m < 60
            && s < 60)
            .then(|| day_of(year, month, day) * 86_400 + h * 3_600 + m * 60 + s)
    };
    let today = local_seconds(wall_clock_s, utc_offset_min) / 86_400;
    let mut out = alloc::string::String::new();
    let (mut at, mut from) = (0, 0);
    while at < bytes.len() {
        let Some(made) = made_at(at) else {
            at += 1;
            continue;
        };
        let local = local_seconds(made, utc_offset_min);
        out.push_str(&text[from..at]);
        let time = clock_hm(local);
        out.push_str(&if local / 86_400 == today {
            alloc::format!("{}:{:02} の版", time.as_str(), local % 60)
        } else {
            let (_, month, day) = civil(local / 86_400);
            alloc::format!("{month}/{day} {} の版", time.as_str())
        });
        at += LONG;
        from = at;
    }
    (from != 0).then(|| {
        out.push_str(&text[from..]);
        out
    })
}

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const WEEKDAYS_JA: [&str; 7] = ["木", "金", "土", "日", "月", "火", "水"];

/// The date of a wall clock already moved to the desktop's offset, for a
/// reader: "2026年12月1日（火）".
pub(super) fn date(local_s: u64) -> ShellText {
    let days = local_s / 86_400;
    let (year, month, day) = civil(days);
    text(format_args!(
        "{year}年{month}月{day}日（{}）",
        WEEKDAYS_JA[(days % 7) as usize]
    ))
}

/// The date and the time of a wall clock in a place that far from UTC, as a
/// line to read: "2026-12-01 Tue 14:03:22 JST (+09:00)". `None` without a
/// clock.
pub fn shell_date_line(wall_clock_s: u64, utc_offset_min: i16) -> Option<alloc::string::String> {
    if wall_clock_s == 0 {
        return None;
    }
    let local = local_seconds(wall_clock_s, utc_offset_min);
    let days = local / 86_400;
    let (year, month, day) = civil(days);
    Some(alloc::format!(
        "{year}-{month:02}-{day:02} {} {:02}:{:02}:{:02} {} ({})",
        WEEKDAYS[(days % 7) as usize],
        local / 3600 % 24,
        local / 60 % 60,
        local % 60,
        zone(utc_offset_min).as_str(),
        offset(utc_offset_min).as_str()
    ))
}

/// The time of day of a wall clock in a place that far from UTC, "14:03".
pub fn shell_clock_line(wall_clock_s: u64, utc_offset_min: i16) -> alloc::string::String {
    if wall_clock_s == 0 {
        return alloc::string::String::from("--:--");
    }
    clock_hm(local_seconds(wall_clock_s, utc_offset_min))
        .as_str()
        .into()
}

pub(super) fn count(n: u32, one: &str, many: &str) -> ShellText {
    if n == 1 {
        text(format_args!("1 {one}"))
    } else {
        text(format_args!("{n} {many}"))
    }
}
