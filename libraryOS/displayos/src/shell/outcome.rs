//! How a command line ended, as the shell knows it, and the words it says
//! when a command could not do what was asked. Pure code: the dispatcher
//! notes what each branch ends with, and the line's block shows the exit
//! status that follows from it.
//!
//! Every error has one shape: `<command>: <what happened>`, and a command
//! used the wrong way says how it is used on the line below, as
//! `使い方: <command> <form>`.

use alloc::format;
use alloc::string::String;

/// What a command line ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Outcome {
    /// It did what was asked.
    Done,
    /// It goes on after the line: a program it started ends later, and that
    /// end is the line's status (`run`), or the answer comes later from
    /// another program (`note`).
    Later,
    /// It could not: what it acts on is not there, or the system refused.
    Failed,
    /// It was used the wrong way.
    Misused,
    /// No command has that name.
    Unknown,
}

impl Outcome {
    /// The exit status the line's block shows; `None` while the end is not
    /// the shell's to know.
    pub(crate) const fn status(self) -> Option<i32> {
        match self {
            Self::Done => Some(0),
            Self::Later => None,
            Self::Failed => Some(1),
            Self::Misused => Some(2),
            Self::Unknown => Some(127),
        }
    }

    /// What a line that noted both ended with: the worse of the two. A
    /// failure stays one whatever else the command noted after it.
    pub(crate) fn and(self, other: Self) -> Self {
        self.max(other)
    }
}

/// `<command>: <what>`, the shape of every error the shell says.
pub(crate) fn failure(command: &str, what: &str) -> String {
    format!("{command}: {what}\n")
}

/// What went wrong and how the command is used: `form` is what stands
/// behind its name.
pub(crate) fn misuse(command: &str, what: &str, form: &str) -> String {
    let form = form.trim_end();
    let mut text = failure(command, what);
    if form.is_empty() {
        text.push_str(&format!("使い方: {command}\n"));
    } else {
        // A form of several lines keeps them under the first.
        let mut lines = form.lines();
        let first = lines.next().unwrap_or("");
        text.push_str(&format!("使い方: {command} {first}\n"));
        for line in lines {
            text.push_str(&format!("        {line}\n"));
        }
    }
    text
}

/// What the shell says when the usual reason for a misuse is all there is.
pub(crate) const MISUSED: &str = "書き方が違います";

/// A word that names no command. `hint`, when there is one, is the line
/// below it (the next stage offers a near name there).
pub(crate) fn unknown(word: &str, hint: Option<&str>) -> String {
    let mut text = format!("{word} というコマンドはありません。\n");
    match hint {
        Some(hint) => {
            text.push_str(hint);
            text.push('\n');
        }
        None => text.push_str("help でコマンドの一覧を出します。\n"),
    }
    text
}
