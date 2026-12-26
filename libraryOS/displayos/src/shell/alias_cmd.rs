//! `alias` and `unalias`: reading their lines and what they say. Pure
//! text code; the aliases themselves are data of the composition
//! (`ui::shell::aliases`), and the dispatcher puts a change into effect.

use alloc::string::String;
use alloc::vec::Vec;

/// What an `alias` or `unalias` line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AliasLine {
    /// `alias`: every alias.
    List,
    /// `alias <name>`: that one.
    Show(String),
    /// `alias <name>=<command>`.
    Define(String, String),
    /// `unalias <name>`.
    Remove(String),
    /// Used the wrong way.
    Misused,
}

/// How `alias` is used.
pub(crate) const ALIAS_FORM: &str = "[<name>=<command...>]";
/// How `unalias` is used.
pub(crate) const UNALIAS_FORM: &str = "<name>";

fn unquote(text: &str) -> &str {
    let text = text.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    text
}

/// Reads the words after `alias` (`unalias` when `remove`) as they were
/// typed.
pub(crate) fn alias_line(rest: &str, remove: bool) -> AliasLine {
    let rest = rest.trim();
    if remove {
        return match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
            [name] => AliasLine::Remove(String::from(*name)),
            _ => AliasLine::Misused,
        };
    }
    if rest.is_empty() {
        return AliasLine::List;
    }
    match rest.split_once('=') {
        Some((name, command)) if !name.trim().is_empty() && !name.contains([' ', '\t']) => {
            let command = unquote(command);
            if command.is_empty() {
                return AliasLine::Misused;
            }
            AliasLine::Define(String::from(name), String::from(command))
        }
        None if !rest.contains([' ', '\t']) => AliasLine::Show(String::from(rest)),
        _ => AliasLine::Misused,
    }
}

/// One alias as `alias` lists it, a line that defines it again.
pub(crate) fn alias_row(name: &str, command: &str) -> String {
    if command.contains([' ', '\t']) {
        alloc::format!("alias {name}='{command}'\n")
    } else {
        alloc::format!("alias {name}={command}\n")
    }
}
