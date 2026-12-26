//! Text of several lines put at the prompt: pasted, or continued with
//! Shift+Enter. Pure (alloc only), so host tests include it by path.
//!
//! A paste of several lines is not typed in at once: the bar asks first
//! (`asked`). Enter runs the lines one by one, each after the one before
//! ended, and stops at the first that ended with a status other than 0
//! (`RunLines`); Space puts them in as one line; Esc drops them.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use super::chain::Joint;

/// What the clipboard gives, as the prompt reads it: line ends of any
/// kind end a line, a tab is a space, other control characters go.
pub fn paste_lines(text: &[char]) -> Vec<Vec<char>> {
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut after_cr = false;
    for &ch in text {
        match ch {
            '\n' if after_cr => {}
            '\n' | '\r' => lines.push(core::mem::take(&mut line)),
            '\t' => line.push(' '),
            ch if ch.is_control() => {}
            ch => line.push(ch),
        }
        after_cr = ch == '\r';
    }
    lines.push(line);
    // A line end at the very end does not start another line.
    while lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// The lines a paste asks about: those that say something. `None` when the
/// paste is one line and goes in as it is.
pub fn asked(lines: &[Vec<char>]) -> Option<usize> {
    let count = lines
        .iter()
        .filter(|line| line.iter().any(|ch| !ch.is_whitespace()))
        .count();
    (lines.len() > 1 && count > 1).then_some(count)
}

/// The lines as one, joined by a space each.
pub fn joined(lines: &[Vec<char>]) -> Vec<char> {
    let mut out = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if at > 0 {
            out.push(' ');
        }
        out.extend_from_slice(line);
    }
    out
}

/// What the bar asks about a paste of `count` lines.
pub fn paste_question(count: usize) -> String {
    alloc::format!("{count} 行を貼り付けます　Enter 1 行ずつ実行　Space 1 行にまとめる　Esc やめる")
}

/// How the line run last stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastLine {
    /// Still running, or the pager shows what it wrote.
    Running,
    /// Ended with this status (`None` for a command that reports none).
    Ended(Option<i32>),
}

/// What comes next of the lines being run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunNext {
    /// Nothing is being run, or the line before has not ended.
    Wait,
    /// The next line to run.
    Send(Vec<char>),
    /// The next piece of a line of several commands (`shell::chain`): it
    /// runs as a line of its own but is not one the user typed, so it is
    /// not kept in the history.
    Piece(Vec<char>),
    /// Line `line` (from 1) ended with `status`: the `left` lines after it
    /// are not run.
    Stopped {
        line: usize,
        status: i32,
        left: usize,
    },
    /// A `&&` or `||` (`sign`) stands behind a command whose end gives no
    /// status: the `left` commands from there on are not run.
    Unsure { sign: &'static str, left: usize },
    /// Every line ran.
    Done(usize),
}

/// Lines run one by one, each after the one before ended, and the pieces
/// of a line of several commands, each as its joint says.
#[derive(Default)]
pub struct RunLines {
    lines: VecDeque<(Joint, Vec<char>)>,
    total: usize,
    sent: usize,
    /// A line was sent and its end is awaited.
    waiting: bool,
    /// What the last command run ended with; a piece skipped leaves it.
    status: Option<i32>,
}

impl RunLines {
    pub const fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            total: 0,
            sent: 0,
            waiting: false,
            status: None,
        }
    }

    /// Starts running `lines`, those that say something, in place of any
    /// still to run.
    pub fn start(&mut self, lines: Vec<Vec<char>>) {
        *self = Self::new();
        self.lines = lines
            .into_iter()
            .filter(|line| line.iter().any(|ch| !ch.is_whitespace()))
            .map(|line| (Joint::Line, line))
            .collect();
        self.total = self.lines.len();
    }

    /// The first piece of a line of several commands runs now: `rest` is to
    /// follow it, before any line still to run.
    pub fn chain(&mut self, rest: Vec<(Joint, Vec<char>)>) {
        if rest.is_empty() {
            return;
        }
        for piece in rest.into_iter().rev() {
            self.lines.push_front(piece);
        }
        self.waiting = true;
    }

    /// Whether lines are being run.
    pub fn active(&self) -> bool {
        self.waiting || !self.lines.is_empty()
    }

    /// Drops the lines and pieces not run yet; how many they were.
    pub fn cancel(&mut self) -> usize {
        let left = self.lines.len();
        *self = Self::new();
        left
    }

    /// What to do next, given how the line run last stands.
    pub fn next(&mut self, last: LastLine) -> RunNext {
        if self.waiting {
            match last {
                LastLine::Running => return RunNext::Wait,
                LastLine::Ended(status) => {
                    self.waiting = false;
                    self.status = status;
                }
            }
        }
        while let Some((joint, line)) = self.lines.pop_front() {
            match joint {
                Joint::Line => {
                    if let Some(status) = self.status.filter(|s| *s != 0)
                        && self.sent > 0
                    {
                        let left = 1 + self
                            .lines
                            .iter()
                            .filter(|(joint, _)| *joint == Joint::Line)
                            .count();
                        let stopped = RunNext::Stopped {
                            line: self.sent,
                            status,
                            left,
                        };
                        *self = Self::new();
                        return stopped;
                    }
                    self.waiting = true;
                    self.sent += 1;
                    return RunNext::Send(line);
                }
                Joint::Always => {
                    self.waiting = true;
                    return RunNext::Piece(line);
                }
                Joint::IfOk | Joint::IfFailed => match self.status {
                    None => {
                        let left = 1 + self.lines.len();
                        *self = Self::new();
                        return RunNext::Unsure {
                            sign: joint.sign(),
                            left,
                        };
                    }
                    Some(status) if (status == 0) == (joint == Joint::IfOk) => {
                        self.waiting = true;
                        return RunNext::Piece(line);
                    }
                    // Skipped: the status stays the one before.
                    Some(_) => {}
                },
            }
        }
        let total = self.total;
        *self = Self::new();
        if total > 0 {
            RunNext::Done(total)
        } else {
            RunNext::Wait
        }
    }
}

/// A line continued on the next (Shift+Enter, or a `\` at its end): the
/// line without the `\`, to which the next one is added.
pub fn continued(line: &[char]) -> Vec<char> {
    let mut out = line.to_vec();
    while out.last().is_some_and(|ch| ch.is_whitespace()) {
        out.pop();
    }
    if out.last() == Some(&'\\') {
        out.pop();
    }
    while out.last().is_some_and(|ch| ch.is_whitespace()) {
        out.pop();
    }
    out
}

/// Whether Enter on `line` continues it on the next line: it ends with a
/// `\` (blanks after it aside).
pub fn ends_continued(line: &[char]) -> bool {
    line.iter().rev().find(|ch| !ch.is_whitespace()) == Some(&'\\')
}

/// The command the continued pieces and the last line make: joined by a
/// space each.
pub fn with_continued(pieces: &[char], line: &[char]) -> Vec<char> {
    if pieces.is_empty() {
        return line.to_vec();
    }
    let mut out = pieces.to_vec();
    if !line.is_empty() {
        out.push(' ');
        out.extend_from_slice(line);
    }
    out
}
