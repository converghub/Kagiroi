//! The user's aliases: a short name that stands for the start of a
//! command line (`alias ll=fs ls`). Data of the composition, kept with it.
//!
//! Only the first word of a line is looked up, and an alias may name
//! another alias once: `a` → `b …` → what `b` stands for, and no further.
//! An alias cannot name itself, directly or through the other, and the
//! names of the built-in commands (`SHELL_RESERVED_WORDS`) cannot be
//! aliases: a built-in command is never hidden.
//!
//! Text form, one line per alias:
//!
//! ```text
//! alias.ll = fs ls
//! ```

extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

use super::apps::ShellCommandV1;
use super::custom::ShellNameV1;

/// Aliases a composition can hold.
pub const SHELL_ALIAS_SLOTS: usize = 8;
/// Longest name of an alias.
pub const SHELL_ALIAS_NAME_MAX: usize = 16;

/// Every word that runs a built-in command, the fixed short names of the
/// command table (`s`, `gov` …) included. A host test keeps it equal to the
/// table (`shell::completion::COMMANDS`).
#[rustfmt::skip]
pub const SHELL_RESERVED_WORDS: &[&str] = &[
    "help", "clear", "echo", "less", "alias", "unalias", "shell", "theme", "licences", "task", "ai",
    "ime", "notify", "win", "term", "ansi", "scene3d", "space", "hud", "fs", "note", "memo", "files", "shot",
    "storage", "spawn", "s", "spawn-elf", "spawn-pe", "spawn-elf-path", "codex-cli-preflight",
    "import", "apps", "open", "codex", "run", "wsk", "tool", "service", "pkg", "update", "hello_world", "ps", "kill", "messages", "date", "shutdown", "restart",
    "poweroff", "power", "governor", "gov", "orch", "namespace", "ns", "sched", "res", "surf",
    "acpi", "net", "udp", "log", "dmesg", "route", "perf", "diag", "procstats", "pf",
    "keytrace", "ringstat", "rebind_stdout", "wayland",
];

/// One alias. A free slot has an empty name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellAliasV1 {
    pub name: ShellNameV1,
    /// What the name stands for.
    pub command: ShellCommandV1,
}

impl ShellAliasV1 {
    pub const EMPTY: Self = Self {
        name: ShellNameV1::EMPTY,
        command: ShellCommandV1::EMPTY,
    };

    pub const fn is_defined(&self) -> bool {
        !self.name.is_empty()
    }
}

fn first_word(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
        .split([' ', '\t'])
        .next()
        .unwrap_or("")
}

/// Whether `word` runs a built-in command.
pub fn shell_word_is_reserved(word: &str) -> bool {
    SHELL_RESERVED_WORDS.contains(&word)
}

/// Reads the alias `name` for `command`. The reasons are said to the user.
pub fn parse_shell_alias(name: &str, command: &str) -> Result<ShellAliasV1, &'static str> {
    parse_alias(name, command, false)
}

/// Old compositions could name an alias "task" or "files" before those
/// commands appeared in the table. Retain the definition for renaming or
/// deletion. Expansion always checks the current reserved words, even after
/// a load.
pub(super) fn read_shell_alias(name: &str, command: &str) -> Result<ShellAliasV1, &'static str> {
    parse_alias(name, command, matches!(name, "task" | "files"))
}

fn parse_alias(name: &str, command: &str, legacy: bool) -> Result<ShellAliasV1, &'static str> {
    let shape = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && !name.starts_with('-');
    let name = ShellNameV1::new(name, SHELL_ALIAS_NAME_MAX)
        .filter(|_| shape)
        .ok_or("名前は英数字と - と _ の 16 文字までです")?;
    if !legacy && shell_word_is_reserved(name.as_str()) {
        return Err("組み込みのコマンドの名前です。組み込みは隠せません");
    }
    let command =
        ShellCommandV1::new(command).ok_or("展開は # を含まない 160 文字までの英数字と記号です")?;
    let joined = ["&&", "||", ";"]
        .iter()
        .any(|sign| command.as_str().contains(sign));
    if joined {
        return Err("展開に ; && || は使えません。1 つのコマンドにしてください");
    }
    if first_word(command.as_str()) == name.as_str() {
        return Err("自分自身を呼ぶ alias は作れません");
    }
    Ok(ShellAliasV1 { name, command })
}

/// Writes what `parse_shell_alias` reads back as the command.
pub fn write_shell_alias(alias: &ShellAliasV1, out: &mut impl fmt::Write) -> fmt::Result {
    out.write_str(alias.command.as_str())
}

/// Whether `alias`, put beside `others`, would call itself through one of
/// them: `a` → `b …` and `b` → `a …`.
pub fn shell_alias_loops(alias: &ShellAliasV1, others: &[ShellAliasV1]) -> bool {
    let next = first_word(alias.command.as_str());
    others
        .iter()
        .filter(|other| other.is_defined() && other.name != alias.name)
        .any(|other| {
            other.name.as_str() == next && first_word(other.command.as_str()) == alias.name.as_str()
        })
}

/// `line` with its first word put in place of what the alias of that name
/// stands for, and once more when that starts with another alias. `None`
/// when the first word is no alias, or a built-in command's.
pub fn shell_alias_expanded(aliases: &[ShellAliasV1], line: &[char]) -> Option<Vec<char>> {
    let mut line: Vec<char> = line.to_vec();
    let mut changed = false;
    let mut used: Option<ShellNameV1> = None;
    for _ in 0..2 {
        let start = line
            .iter()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .count();
        let end = start
            + line[start..]
                .iter()
                .take_while(|ch| !matches!(ch, ' ' | '\t'))
                .count();
        let word: alloc::string::String = line[start..end].iter().collect();
        if word.is_empty() || shell_word_is_reserved(&word) {
            break;
        }
        let Some(alias) = aliases
            .iter()
            .find(|alias| alias.is_defined() && alias.name.as_str() == word)
            .filter(|alias| used != Some(alias.name))
        else {
            break;
        };
        used = Some(alias.name);
        let mut out: Vec<char> = line[..start].to_vec();
        out.extend(alias.command.as_str().chars());
        out.extend_from_slice(&line[end..]);
        line = out;
        changed = true;
    }
    changed.then_some(line)
}
