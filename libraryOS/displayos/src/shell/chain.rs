//! A command line of several commands joined by `;`, `&&` and `||`: where
//! it is cut, and how each piece is to follow the one before. Pure text
//! code, so host tests include it by path.
//!
//! The pieces run left to right, each its own line with its own block:
//! after `;` the next always runs, after `&&` only when the one before
//! ended with 0, after `||` only when it ended with something else. A
//! piece that is skipped leaves the status as it was, so `a && b || c`
//! runs `c` when `a` failed. A sign inside quotes around a word is text,
//! and so is a lone `&` or `|` (the pipe is the piece's own).

use super::pipe;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// How a piece follows the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joint {
    /// A line of its own: a pasted line, which runs unless the line before
    /// it failed (`paste::RunLines`).
    Line,
    /// `;`: it runs whatever the one before ended with.
    Always,
    /// `&&`: it runs when the one before ended with 0.
    IfOk,
    /// `||`: it runs when the one before ended with something else.
    IfFailed,
}

impl Joint {
    /// The sign as it is typed.
    pub(crate) const fn sign(self) -> &'static str {
        match self {
            Self::Line => "\n",
            Self::Always => ";",
            Self::IfOk => "&&",
            Self::IfFailed => "||",
        }
    }
}

/// The signs of a line outside quotes: where each stands and which it is.
fn signs(line: &[char]) -> Vec<(Range<usize>, Joint)> {
    let mut out = Vec::new();
    for word in pipe::words(line) {
        if word.quoted {
            continue;
        }
        let mut at = word.start;
        while at < word.end {
            let pair = line.get(at + 1).filter(|_| at + 1 < word.end);
            let joint = match (line[at], pair) {
                (';', _) => Some((1, Joint::Always)),
                ('&', Some('&')) => Some((2, Joint::IfOk)),
                ('|', Some('|')) => Some((2, Joint::IfFailed)),
                _ => None,
            };
            match joint {
                Some((len, joint)) => {
                    out.push((at..at + len, joint));
                    at += len;
                }
                None => at += 1,
            }
        }
    }
    out
}

fn trimmed(line: &[char], range: Range<usize>) -> Range<usize> {
    let blank = |ch: &char| matches!(ch, ' ' | '\t');
    let start = range.start
        + line[range.clone()]
            .iter()
            .take_while(|ch| blank(ch))
            .count();
    let end = range.end
        - line[start..range.end]
            .iter()
            .rev()
            .take_while(|ch| blank(ch))
            .count();
    start..end
}

/// The pieces of a line, as ranges of it with how each follows the one
/// before (`Joint::Always` for the first), empty ones included.
pub(crate) fn pieces(line: &[char]) -> Vec<(Joint, Range<usize>)> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut joint = Joint::Always;
    for (sign, next) in signs(line) {
        out.push((joint, trimmed(line, from..sign.start)));
        from = sign.end;
        joint = next;
    }
    out.push((joint, trimmed(line, from..line.len())));
    out
}

/// Where the piece the end of `line` is in starts: just behind the last
/// sign, or 0.
pub(crate) fn piece_start(line: &[char]) -> usize {
    signs(line).last().map_or(0, |(sign, _)| sign.end)
}

/// What a line is as a chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Chain {
    /// One command: the line runs as it is.
    One,
    /// The first piece, which runs now, and the ones after it with how
    /// each follows.
    Many(Vec<char>, Vec<(Joint, Vec<char>)>),
    /// Nothing is run, and why.
    Refused(String),
}

/// Reads a line for its pieces. `answers_later` says of a piece whether
/// the end of what it does comes later from another program and cannot be
/// waited for (`note`): a `&&` or `||` behind such a piece has no status
/// to go by, and the line is refused before anything runs.
pub(crate) fn chain(line: &[char], answers_later: impl Fn(&[char]) -> bool) -> Chain {
    let pieces = pieces(line);
    if pieces.len() < 2 {
        return Chain::One;
    }
    let last = pieces.len() - 1;
    for (at, (joint, range)) in pieces.iter().enumerate() {
        if !range.is_empty() {
            continue;
        }
        // A `;` may end the line.
        if at == last && *joint == Joint::Always {
            continue;
        }
        return Chain::Refused(match (at, pieces.get(at + 1)) {
            (0, Some((next, _))) => {
                alloc::format!("shell: {} の前にコマンドがありません\n", next.sign())
            }
            _ => alloc::format!("shell: {} の後にコマンドがありません\n", joint.sign()),
        });
    }
    for pair in pieces.windows(2) {
        let [(_, before), (joint, _)] = pair else {
            continue;
        };
        if matches!(joint, Joint::IfOk | Joint::IfFailed) && answers_later(&line[before.clone()]) {
            let first: String = line[before.clone()]
                .iter()
                .take_while(|ch| !matches!(ch, ' ' | '\t'))
                .collect();
            return Chain::Refused(alloc::format!(
                "shell: {first} の結果はあとで届くので、{} の先を決められません。何も実行していません\n",
                joint.sign()
            ));
        }
    }
    let mut pieces = pieces
        .into_iter()
        .filter(|(_, range)| !range.is_empty())
        .map(|(joint, range)| (joint, line[range].to_vec()));
    let Some((_, first)) = pieces.next() else {
        return Chain::One;
    };
    // `ls;` is one command after all: its rest is empty.
    Chain::Many(first, pieces.collect())
}
