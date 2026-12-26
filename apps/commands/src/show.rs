//! How names, sizes and times are written, and for whom.
use std::ffi::OsStr;
use std::fs::Metadata;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};

/// The screen a person looks at.
#[derive(Clone, Copy)]
pub struct Screen {
    pub cols: usize,
}

/// Whether a person sees the output: it goes to a terminal, or, in the
/// desktop's terminal, where the errors go too. Behind a `|` or `>` it does
/// not.
pub fn shown() -> Option<Screen> {
    let cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|cols| cols.parse().ok());
    let same = || {
        use std::os::fd::AsFd;
        let of = |fd: std::os::fd::BorrowedFd<'_>| {
            let file = std::fs::File::from(fd.try_clone_to_owned().ok()?);
            let meta = file.metadata().ok()?;
            // 1 is the number of a pipe without a number of its own.
            (meta.file_type().is_fifo() && meta.ino() > 1).then(|| (meta.dev(), meta.ino()))
        };
        let (out, err) = (of(std::io::stdout().as_fd()), of(std::io::stderr().as_fd()));
        out.is_some() && out == err
    };
    let looked_at = std::io::stdout().is_terminal() || cols.is_some() && same();
    looked_at.then(|| Screen {
        cols: cols.unwrap_or(80),
    })
}

pub const FOLDER: &str = "1;34";
pub const LINK: &str = "36";
pub const PROGRAM: &str = "32";
pub const FAINT: &str = "2";
pub const FOUND: &str = "1;31";
pub const PLACE: &str = "35";

/// `text` in a color, for a person.
pub fn color(screen: Option<Screen>, code: &str, text: &str) -> String {
    if screen.is_none() || code.is_empty() || text.is_empty() {
        text.into()
    } else {
        format!("\x1b[{code}m{text}\x1b[0m")
    }
}

/// The color of a thing by what it is.
pub fn color_of(meta: &Metadata) -> &'static str {
    if meta.is_dir() {
        FOLDER
    } else if meta.is_symlink() {
        LINK
    } else if meta.mode() & 0o111 != 0 {
        PROGRAM
    } else {
        ""
    }
}

/// A name as it can be shown: a letter that moves the cursor is not written.
pub fn name(name: &OsStr) -> String {
    name.to_string_lossy()
        .chars()
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect()
}

/// A name for the reader of the output: as it is, unless a person reads it.
pub fn write_name(
    out: &mut dyn Write,
    screen: Option<Screen>,
    path: &OsStr,
) -> std::io::Result<()> {
    if screen.is_some() {
        out.write_all(name(path).as_bytes())
    } else {
        out.write_all(path.as_bytes())
    }
}

/// Columns a character takes on the screen.
pub fn cells(ch: char) -> usize {
    match u32::from(ch) {
        0x300..=0x36f | 0x3099 | 0x309a | 0x200b..=0x200f | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f
        | 0x2e80..=0x303e
        | 0x3041..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe6f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f300..=0x1f64f
        | 0x1f900..=0x1f9ff
        | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

pub fn width(text: &str) -> usize {
    text.chars().map(cells).sum()
}

/// Names in columns, read from top to bottom: each with its width and as it
/// is written.
pub fn columns(out: &mut dyn Write, names: &[(usize, String)], cols: usize) -> std::io::Result<()> {
    const GAP: usize = 2;
    let (mut across, mut widths) = (1, vec![0]);
    for tried in 2..=names.len().min(cols / (GAP + 1)).max(1) {
        let rows = names.len().div_ceil(tried);
        let wide: Vec<usize> = names
            .chunks(rows)
            .map(|column| column.iter().map(|one| one.0).max().unwrap_or(0))
            .collect();
        if wide.iter().sum::<usize>() + GAP * (wide.len() - 1) <= cols {
            (across, widths) = (wide.len(), wide);
        }
    }
    let rows = names.len().div_ceil(across);
    for row in 0..rows {
        for (at, wide) in widths.iter().enumerate().take(across) {
            let Some((taken, text)) = names.get(at * rows + row) else {
                break;
            };
            let more = names.len() > (at + 1) * rows + row;
            let pad = if more {
                wide - taken.min(wide) + GAP
            } else {
                0
            };
            write!(out, "{text}{:pad$}", "")?;
        }
        writeln!(out)?;
    }
    Ok(())
}

/// A size a person reads: `812`, `1.2K`, `34M`.
pub fn human(size: u64) -> String {
    let (mut size, mut unit) = (size as f64, "");
    for next in ["K", "M", "G", "T"] {
        if size < 1024.0 {
            break;
        }
        (size, unit) = (size / 1024.0, next);
    }
    if unit.is_empty() || size >= 9.95 {
        format!("{:.0}{unit}", size)
    } else {
        format!("{size:.1}{unit}")
    }
}

/// `drwxr-xr-x`
pub fn mode(meta: &Metadata) -> String {
    let kind = meta.file_type();
    let mut text = String::from(if kind.is_dir() {
        "d"
    } else if kind.is_symlink() {
        "l"
    } else if kind.is_fifo() {
        "p"
    } else if kind.is_socket() {
        "s"
    } else if kind.is_char_device() {
        "c"
    } else if kind.is_block_device() {
        "b"
    } else {
        "-"
    });
    for at in (0..9).rev() {
        let set = meta.mode() >> at & 1 == 1;
        text.push(if set { ['x', 'w', 'r'][at % 3] } else { '-' });
    }
    text
}

/// Seconds the clock on the wall is ahead of UTC: `TZ` as `<+09>-09` or
/// `JST-9` (whose sign says how far UTC is ahead).
fn zone() -> i64 {
    std::env::var("TZ")
        .ok()
        .as_deref()
        .and_then(offset)
        .unwrap_or(0)
}

pub fn offset(zone: &str) -> Option<i64> {
    let after = match zone.strip_prefix('<') {
        Some(rest) => rest.split_once('>')?.1,
        None => zone.trim_start_matches(|ch: char| ch.is_ascii_alphabetic()),
    };
    let (sign, digits) = match after.strip_prefix('-') {
        Some(digits) => (1, digits),
        None => (-1, after.strip_prefix('+').unwrap_or(after)),
    };
    let (hours, minutes) = digits.split_once(':').unwrap_or((digits, "0"));
    let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
    Some(sign * (hours * 3600 + minutes * 60))
}

/// A moment on the clock on the wall.
pub struct Moment {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub weekday: usize,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    pub ahead: i64,
}

pub fn moment(seconds: i64) -> Moment {
    let ahead = zone();
    let local = seconds + ahead;
    let (days, rest) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    // Days from the first of March of the year 0, in eras of 400 years.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    Moment {
        year: year + era * 400 + i64::from(month <= 2),
        month,
        day: of_year - (153 * shifted + 2) / 5 + 1,
        weekday: (days + 4).rem_euclid(7) as usize,
        hour: rest / 3600,
        minute: rest / 60 % 60,
        second: rest % 60,
        ahead,
    }
}

/// `2026-12-24 06:10`
pub fn when(seconds: i64) -> String {
    let at = moment(seconds);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        at.year, at.month, at.day, at.hour, at.minute
    )
}
