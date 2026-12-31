//! What a file is by its name, and how its size and its day are said.

use crate::runtime::files_core::{Entry, Name, Nature};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Folder,
    Photo,
    Film,
    Music,
    Text,
    Table,
    Code,
    Paper,
    Pack,
    Program,
    Link,
    Other,
}

impl Kind {
    pub fn of(name: &str, nature: Nature) -> Self {
        match nature {
            Nature::Folder => return Self::Folder,
            Nature::Link => return Self::Link,
            Nature::Other => return Self::Other,
            Nature::File | Nature::Text | Nature::Program => {}
        }
        match ending(name).to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "avif"
            | "svg" => Self::Photo,
            "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => Self::Film,
            "mp3" | "m4a" | "flac" | "wav" | "ogg" | "opus" | "aac" => Self::Music,
            "csv" | "tsv" => Self::Table,
            "py" | "rs" | "js" | "ts" | "c" | "h" | "cpp" | "hpp" | "cc" | "go" | "java" | "rb"
            | "sh" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "lua" => {
                Self::Code
            }
            "txt" | "md" | "log" => Self::Text,
            "pdf" | "doc" | "docx" | "odt" | "rtf" | "ppt" | "pptx" | "xls" | "xlsx" | "ods" => {
                Self::Paper
            }
            "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" => Self::Pack,
            _ => match nature {
                Nature::Program => Self::Program,
                Nature::Text => Self::Text,
                _ => Self::Other,
            },
        }
    }

    pub const fn said(self) -> &'static str {
        match self {
            Self::Folder => "フォルダー",
            Self::Photo => "画像",
            Self::Film => "動画",
            Self::Music => "音楽",
            Self::Text => "文書",
            Self::Table => "表",
            Self::Code => "コード",
            Self::Paper => "書類",
            Self::Pack => "圧縮ファイル",
            Self::Program => "プログラム",
            Self::Link => "リンク",
            Self::Other => "ファイル",
        }
    }

    /// Its first bytes are worth showing.
    pub const fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Table | Self::Code)
    }
}

/// A thing in a folder, as the window has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: Name,
    /// Its name, for the person.
    pub said: Arc<str>,
    pub kind: Kind,
    pub bytes: u64,
    /// When it was last written, since 1970.
    pub when_ms: i64,
    /// Of a folder: how many things lie in it.
    pub count: u32,
    /// The folder it lies in, or came from before it was thrown away.
    pub place: Name,
    /// What it was found by, or when it was thrown away.
    pub note: Arc<str>,
    /// Of a folder: the last files in it, pictures before others.
    pub held: Vec<Name>,
}

impl File {
    /// What the keeper told of a thing in `folder`, or in the bin.
    pub fn new(entry: Entry, folder: &[u8], binned: bool) -> Self {
        let place = if entry.place.is_empty() {
            folder.to_vec()
        } else {
            entry.place
        };
        let path = joined(&place, &entry.name);
        let mut note = String::from_utf8_lossy(&entry.note).into_owned();
        let (mut said, mut place) = (shown(&entry.name), place);
        if binned {
            let mut lines = entry.note.splitn(2, |&byte| byte == b'\n');
            let origin = lines.next().unwrap_or_default();
            said = shown(last(origin));
            place = parent(origin).to_vec();
            note = shown(lines.next().unwrap_or_default());
        }
        Self {
            kind: Kind::of(&said, entry.nature),
            said: Arc::from(said.as_str()),
            path,
            bytes: entry.bytes,
            when_ms: entry.when_ms,
            count: entry.count,
            place,
            note: Arc::from(note.as_str()),
            held: entry.held,
        }
    }

    /// A file of which no more is known than where it lies.
    pub fn at(path: Name, when_ms: i64) -> Self {
        let said = shown(last(&path));
        Self {
            kind: Kind::of(&said, Nature::File),
            said: Arc::from(said.as_str()),
            bytes: 0,
            when_ms,
            count: 0,
            place: parent(&path).to_vec(),
            note: Arc::from(""),
            held: Vec::new(),
            path,
        }
    }

    /// Of a folder: one of the last files in it.
    pub fn holds(&self, at: u8) -> Option<Self> {
        let name = self.held.get(usize::from(at))?;
        Some(Self::at(joined(&self.path, name), self.when_ms))
    }

    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }

    /// Its name as the disk has it.
    pub fn name(&self) -> &[u8] {
        last(&self.path)
    }
}

pub fn shown(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

pub fn joined(folder: &[u8], name: &[u8]) -> Name {
    let mut path = folder.to_vec();
    if path.last() != Some(&b'/') {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

pub fn last(path: &[u8]) -> &[u8] {
    path.rsplit(|&byte| byte == b'/').next().unwrap_or(path)
}

pub fn parent(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|&byte| byte == b'/') {
        Some(0) => &path[..1],
        Some(at) => &path[..at],
        None => path,
    }
}

/// Whether `path` is `folder` or lies in it.
pub fn lies_in(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

/// The letters after the last point of a name; none of a name that only
/// begins with one.
pub fn ending(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((before, end)) if !before.is_empty() => end,
        _ => "",
    }
}

/// How many bytes, as a number and its unit, in steps of 1000.
pub fn size(bytes: u64) -> (String, &'static str) {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut whole, mut unit) = (bytes, 0);
    let mut tenths = 0;
    while whole >= 1000 && unit + 1 < UNITS.len() {
        tenths = whole % 1000 / 100;
        whole /= 1000;
        unit += 1;
    }
    let number = if unit < 2 || whole >= 100 {
        format!("{whole}")
    } else {
        format!("{whole}.{tenths}")
    };
    (number, UNITS[unit])
}

pub fn size_said(bytes: u64) -> String {
    let (number, unit) = size(bytes);
    format!("{number} {unit}")
}

/// Year, month and day of a number of days since 1970.
fn date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

const DAY_MS: i64 = 86_400_000;

/// `2026-12-31T10:20:30` in milliseconds since 1970, in the time it is
/// written in.
pub fn moment(text: &str) -> Option<i64> {
    let mut parts = text.split(['-', 'T', ':']).map(str::parse::<i64>);
    let mut next = || parts.next()?.ok();
    let (year, month, day) = (next()?, next()?, next()?);
    let clock = (next()? * 60 + next()?) * 60 + next()?;
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 1;
    let days = era * 146_097 + doe - 719_468;
    Some(days * DAY_MS + clock * 1000)
}

/// The day something was written; `now_ms` and `when_ms` since 1970 in the
/// person's own time. The clock is added to today and yesterday.
pub fn day(when_ms: i64, now_ms: i64) -> String {
    let (then, today) = (when_ms.div_euclid(DAY_MS), now_ms.div_euclid(DAY_MS));
    let minutes = when_ms.rem_euclid(DAY_MS) / 60_000;
    let clock = format!("{}:{:02}", minutes / 60, minutes % 60);
    match today - then {
        0 => return format!("今日 {clock}"),
        1 => return format!("昨日 {clock}"),
        _ => {}
    }
    let (year, month, day) = date(then);
    if year == date(today).0 {
        format!("{month}月{day}日")
    } else {
        format!("{year}年{month}月{day}日")
    }
}

/// The order of names as a person reads them: numbers by their size, and
/// large and small letters alike.
pub fn order(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.chars().peekable(), b.chars().peekable());
    loop {
        let (Some(&x), Some(&y)) = (left.peek(), right.peek()) else {
            return left
                .peek()
                .is_some()
                .cmp(&right.peek().is_some())
                .then_with(|| a.cmp(b));
        };
        let said = if x.is_ascii_digit() && y.is_ascii_digit() {
            number(&mut left).cmp(&number(&mut right))
        } else {
            left.next();
            right.next();
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if said != Ordering::Equal {
            return said;
        }
    }
}

fn number(from: &mut core::iter::Peekable<core::str::Chars<'_>>) -> u128 {
    let mut value = 0u128;
    while let Some(digit) = from.peek().and_then(|ch| ch.to_digit(10)) {
        value = value.saturating_mul(10).saturating_add(digit.into());
        from.next();
    }
    value
}
