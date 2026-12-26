//! What `fs cat` prints of a text when its lines are asked for: a range
//! written after the file's name (`notes:3-8`, `notes:5`) picks them, and
//! each line comes after its number. Pure (alloc only), so host tests
//! include it by path.

use alloc::string::String;
use core::fmt::Write as _;

/// The color of the numbers: SGR 90, bright black, which the terminal
/// fits to its ground; 39 goes back to the terminal's own ink.
const FAINT: &str = "\x1b[90m";
const INK: &str = "\x1b[39m";

/// Lines `from` through `to` of a text, counted from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LineRange {
    pub(crate) from: usize,
    pub(crate) to: usize,
}

/// The file's name in `arg`, and the lines asked for after its last `:`
/// when what follows is made of digits and `-` only; `None` without such a
/// part. A part that is no range says why, in one line.
pub(crate) fn split_target(arg: &str) -> (&str, Option<Result<LineRange, String>>) {
    match arg.rsplit_once(':') {
        Some((name, spec))
            if !name.is_empty() && spec.chars().all(|ch| ch.is_ascii_digit() || ch == '-') =>
        {
            (name, Some(range(spec)))
        }
        _ => (arg, None),
    }
}

/// `spec` read as `<line>` or `<from>-<to>`, lines counted from 1.
fn range(spec: &str) -> Result<LineRange, String> {
    let line = |text: &str| text.parse::<usize>().ok().filter(|n| *n > 0);
    let (from, to) = match spec.split_once('-') {
        Some((from, to)) => (line(from), line(to)),
        None => (line(spec), line(spec)),
    };
    match (from, to) {
        (Some(from), Some(to)) if from <= to => Ok(LineRange { from, to }),
        (Some(from), Some(to)) => Err(alloc::format!(
            "lines {from}-{to} run backwards; give the first line first"
        )),
        _ => Err(alloc::format!(
            "\"{spec}\" is no line range; write <name>:<line> or <name>:<from>-<to>, counting from 1"
        )),
    }
}

/// The lines of `text` in `range` (all of them without one), each after
/// its number right-aligned to the widest number shown and a blank; the
/// numbers in a faint color when `color`. A range that starts past the last
/// line is refused in words; one that ends past it stops there.
pub(crate) fn numbered(
    text: &str,
    range: Option<LineRange>,
    color: bool,
) -> Result<String, String> {
    let total = text.lines().count();
    let (from, to) = match range {
        Some(range) if range.from > total => {
            return Err(match total {
                0 => String::from("it has no lines"),
                1 => alloc::format!("line {} is past its end; it has 1 line", range.from),
                total => {
                    alloc::format!("line {} is past its end; it has {total} lines", range.from)
                }
            });
        }
        Some(range) => (range.from, range.to.min(total)),
        None => (1, total),
    };
    let width = alloc::format!("{to}").len();
    let mut out = String::new();
    for (number, line) in (1..).zip(text.lines()).skip(from - 1).take(to + 1 - from) {
        if color {
            out.push_str(FAINT);
        }
        let _ = write!(out, "{number:>width$}");
        if color {
            out.push_str(INK);
        }
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}
