//! The lines typed at the prompt, as they are kept: which line goes in, in
//! what order, and the file that keeps them across boots. Pure (alloc and
//! heapless only), so host tests include it by path; `history_store` hands
//! the file to StorageOS.
//!
//! The file is text: a first line that names its form, then one typed line
//! per line, the oldest first. It is written whole into one request of the
//! storage channel, so it holds the newest lines that fit there.

use alloc::string::String;
use alloc::vec::Vec;

/// Its name on the disk, beside the composition (`shell.json`).
pub const HISTORY_FILE: &str = "shell_history.txt";
/// The first line of the file: what reads it knows the form.
pub const HISTORY_HEADER: &str = "kagiroi.shell_history.v1";
/// Characters a kept line can have. A longer line is not kept: it is not
/// cut, since a cut line run again would be another command.
pub const HISTORY_LINE_CHARS: usize = 256;
/// Bytes of the file: one page of the storage channel (4096 bytes) less
/// the request's name and its length.
pub const HISTORY_FILE_BYTES: usize = 4096 - 2 - HISTORY_FILE.len();

/// What a line of the file starts with that nobody typed: the rest opens a
/// program that had its window open.
const OPEN: &str = "#open ";
/// Lines of that kind the file has at most.
const OPEN_MAX: usize = 6;

/// One kept line.
pub type Entry = heapless::Vec<char, HISTORY_LINE_CHARS>;

/// Whether `line` can be kept at all: it says something, fits an entry and
/// has no control character (the file keeps one line per line). Whether a
/// line holds what must not be kept is the shell's to say before.
pub fn keepable(line: &[char]) -> bool {
    line.len() <= HISTORY_LINE_CHARS
        && line.iter().any(|ch| !ch.is_whitespace())
        && !line.iter().any(|ch| ch.is_control())
}

fn is_open(line: &[char]) -> bool {
    line.len() > OPEN.len() && OPEN.chars().eq(line[..OPEN.len()].iter().copied())
}

/// Adds `line` as the newest line. The same line typed again is moved to
/// the end instead of being kept twice; the same line as the newest one
/// changes nothing. When full, the oldest line goes. True when the history
/// changed.
pub fn add<const N: usize>(history: &mut heapless::Vec<Entry, N>, line: &[char]) -> bool {
    if N == 0 || !keepable(line) {
        return false;
    }
    if history.last().is_some_and(|last| last.as_slice() == line) {
        return false;
    }
    if let Some(at) = history.iter().position(|entry| entry.as_slice() == line) {
        history.remove(at);
    }
    if history.is_full() {
        history.remove(0);
    }
    let mut entry = Entry::new();
    let _ = entry.extend_from_slice(line);
    let _ = history.push(entry);
    true
}

/// The file for `entries` (oldest first): the newest ones that fit in
/// `HISTORY_FILE_BYTES`, still oldest first, behind the lines that open the
/// programs of `open`. A line that cannot be kept is left out.
pub fn encode<'a>(entries: impl DoubleEndedIterator<Item = &'a [char]>, open: &[String]) -> String {
    let mut room = HISTORY_FILE_BYTES - HISTORY_HEADER.len() - 1;
    let open: Vec<Vec<char>> = open
        .iter()
        .map(|line| OPEN.chars().chain(line.chars()).collect())
        .filter(|line: &Vec<char>| keepable(line) && is_open(line))
        .take(OPEN_MAX)
        .collect();
    room -= open.iter().flatten().map(|ch| ch.len_utf8()).sum::<usize>() + open.len();
    let mut kept: Vec<&[char]> = Vec::new();
    for line in entries.rev() {
        if !keepable(line) || is_open(line) {
            continue;
        }
        let bytes: usize = line.iter().map(|ch| ch.len_utf8()).sum::<usize>() + 1;
        if bytes > room {
            break;
        }
        room -= bytes;
        kept.push(line);
    }
    let mut out = String::with_capacity(HISTORY_FILE_BYTES - room);
    out.push_str(HISTORY_HEADER);
    out.push('\n');
    for line in open.iter().map(Vec::as_slice).chain(kept.into_iter().rev()) {
        out.extend(line.iter());
        out.push('\n');
    }
    out
}

/// The lines of a file, oldest first; `None` for a file in another form,
/// cut short or with a line that could not have been kept. Such a file is
/// given up whole: the history starts empty.
pub fn decode(bytes: &[u8]) -> Option<Vec<Vec<char>>> {
    if bytes.len() > HISTORY_FILE_BYTES {
        return None;
    }
    let text = core::str::from_utf8(bytes).ok()?;
    let body = text.strip_prefix(HISTORY_HEADER)?.strip_prefix('\n')?;
    if !body.is_empty() && !body.ends_with('\n') {
        return None;
    }
    let mut lines = Vec::new();
    for line in body.lines() {
        let line: Vec<char> = line.chars().collect();
        if !keepable(&line) {
            return None;
        }
        lines.push(line);
    }
    Some(lines)
}

/// The lines of a file that open what had its window open.
pub fn opened(bytes: &[u8]) -> Vec<String> {
    let lines = decode(bytes).unwrap_or_default();
    let open = lines.iter().filter(|line| is_open(line));
    open.map(|line| line[OPEN.len()..].iter().collect())
        .collect()
}

/// Makes `history` what it is after a file was read: the lines read, then
/// those typed before it came (a line typed again moves to the end), as
/// many of the newest as fit.
///
/// In place, with the typed lines set aside on the heap. A whole history
/// is half a MiB (512 entries of 1 KiB); built as a second one on the
/// stack, it overflowed DisplayOS's stack on the first boot that found a
/// file, and the desktop never came up.
pub fn merge_read<const N: usize>(history: &mut heapless::Vec<Entry, N>, read: &[Vec<char>]) {
    let typed: Vec<Vec<char>> = history.iter().map(|entry| entry.to_vec()).collect();
    history.clear();
    for line in read.iter().filter(|line| !is_open(line)) {
        add(history, line);
    }
    for line in &typed {
        add(history, line);
    }
}

/// A read may finish after clear or after history was disabled. Keep anything typed since;
/// request a replacement write when the stale file still contains lines.
pub fn apply_disk_read<const N: usize>(
    history: &mut heapless::Vec<Entry, N>,
    bytes: &[u8],
    allow: bool,
) -> bool {
    if !allow {
        return bytes.strip_suffix(b"\n") != Some(HISTORY_HEADER.as_bytes());
    }
    let Some(read) = decode(bytes) else {
        return true;
    };
    // Commands entered before the read can also reorder equal-length histories.
    let edited = !history.is_empty();
    merge_read(history, &read);
    edited
}
