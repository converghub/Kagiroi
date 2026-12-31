//! A line of the terminal that its shell runs: one that starts with a basic
//! command of the files (`ls`, `cp`, `grep`…, `apps/commands`), `cd` or a
//! program of the system (`git`, `python3`). It goes to the system's shell
//! whole, so `*`, `|`, `>` and `&&` mean there what they mean anywhere, and
//! the folder it ends in is the terminal's from then on. Pure text code, so
//! host tests include it by path.

use super::{chain, completion, pipe};
use alloc::string::String;
use alloc::vec::Vec;

/// Where a terminal is when it opens.
pub(crate) const HOME: &str = "/home";
/// Longest folder a terminal keeps.
pub(crate) const FOLDER_MAX: usize = 512;

/// What the shell is started with: the line is its first word. It says in this
/// system's words what it cannot do, and at the end, on a descriptor of its
/// runner (`run_job_wrapper.py`), where it is.
pub(crate) const SCRIPT: &str = include_str!("shell_line.sh");
/// What the shell calls itself in what is left of its own words.
pub(crate) const NAME: &str = "シェル";

/// Words of a shell that may stand between its commands: the desktop has
/// commands of the first two names, and in such a line the shell's are meant.
const ALSO: [&str; 4] = ["echo", "date", ":", "["];

/// The word a line starts with: `ls` of `ls|wc` too.
fn first_word(line: &[char]) -> &[char] {
    let word = pipe::words(line)
        .first()
        .map_or(&[][..], |word| &line[word.start..word.end]);
    let end = word.iter().position(|ch| ";|&<>".contains(*ch));
    &word[..end.unwrap_or(word.len())]
}

fn is_basic(word: &[char]) -> bool {
    completion::BASICS
        .iter()
        .any(|command| completion::word_is(word, command.name))
}

/// Whether the shell runs `line`, one command of a line or all of it.
/// `program` says of a word that is no command here whether it names a
/// program the shell may start.
pub(crate) fn takes(line: &[char], program: &dyn Fn(&str) -> bool) -> bool {
    let word = first_word(line);
    is_basic(word)
        // `echo a > folder/file`: the desktop's own writes only names.
        || completion::word_is(word, "echo") && writes_in_a_folder(line)
        || !word.is_empty()
            && completion::named(word).is_none()
            && program(&word.iter().collect::<String>())
}

fn writes_in_a_folder(line: &[char]) -> bool {
    let words = pipe::words(line);
    let sign = words
        .iter()
        .position(|word| !word.quoted && line[word.start] == '>');
    sign.is_some_and(|at| {
        words[at..]
            .iter()
            .any(|word| line[word.start..word.end].contains(&'/'))
    })
}

/// Whether `line` is the shell's as a whole, with what joins its commands:
/// none of them is one of the desktop's.
pub(crate) fn takes_all(line: &[char], program: &dyn Fn(&str) -> bool) -> bool {
    takes(line, program)
        && chain::pieces(line).into_iter().all(|(_, range)| {
            let word = first_word(&line[range]);
            is_basic(word)
                || ALSO.iter().any(|name| completion::word_is(word, name))
                || completion::named(word).is_none()
        })
}

/// What its job goes by: the command's name.
pub(crate) fn label(line: &[char]) -> String {
    first_word(line).iter().collect()
}

/// A folder as a runner tells it, when it can be one.
pub(crate) fn folder(said: &str) -> Option<String> {
    (said.starts_with('/') && said.len() <= FOLDER_MAX && !said.chars().any(char::is_control))
        .then(|| String::from(said))
}

/// The folder that `said` names for who is in `here`: `~` is home, and what
/// `.` and `..` stand for is gone through.
pub(crate) fn folder_from(here: &str, said: &str) -> String {
    let (from, rest) = match said.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => (HOME, rest),
        _ if said.starts_with('/') => ("", said),
        _ => (here, said),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in from.split('/').chain(rest.split('/')) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            name => parts.push(name),
        }
    }
    alloc::format!("/{}", parts.join("/"))
}

/// A folder as the prompt shows it: from home on, and of a long one its last
/// parts. `None` at home.
pub(crate) fn shown(folder: &str) -> Option<String> {
    const PARTS: usize = 3;
    let from_home = match folder.strip_prefix(HOME) {
        Some("") => return None,
        Some(rest) if rest.starts_with('/') => alloc::format!("~{rest}"),
        _ => String::from(folder),
    };
    let parts: Vec<&str> = from_home.split('/').collect();
    Some(if parts.len() > PARTS + 1 {
        alloc::format!("…/{}", parts[parts.len() - PARTS + 1..].join("/"))
    } else {
        from_home
    })
}
