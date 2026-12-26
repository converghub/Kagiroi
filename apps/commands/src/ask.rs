//! The options of a command: single letters that may stand together (`-la`),
//! letters with a value (`-n 5`, `-n5`) and a few long names.
use crate::run::{Done, Fault};
use std::ffi::{OsStr, OsString};

#[derive(Default)]
pub struct Asked {
    flags: String,
    values: Vec<(char, String)>,
    pub rest: Vec<OsString>,
}

impl Asked {
    pub fn has(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }

    /// Whether `flag` came after every one of `others`.
    pub fn last(&self, flag: char, others: &str) -> bool {
        let at = |c| self.flags.rfind(c);
        self.has(flag) && others.chars().all(|other| at(other) < at(flag))
    }

    pub fn value(&self, flag: char) -> Option<&str> {
        self.all(flag).last()
    }

    pub fn all(&self, flag: char) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .filter(move |(name, _)| *name == flag)
            .map(|(_, value)| value.as_str())
    }

    pub fn number(&self, flag: char) -> Done<Option<usize>> {
        self.value(flag)
            .map(|text| {
                text.parse()
                    .map_err(|_| Fault::Misused(format!("-{flag} の後は数です: {text}")))
            })
            .transpose()
    }
}

/// Reads `args`. `plain` are the letters without a value, `valued` those with
/// one; `long` gives the letter of a long name.
pub fn read(args: &[OsString], plain: &str, valued: &str, long: &[(&str, char)]) -> Done<Asked> {
    let mut asked = Asked::default();
    let mut words = args.iter();
    let missing = |flag| Fault::Misused(format!("-{flag} の後に値がありません"));
    let text = |word: &OsStr| word.to_string_lossy().into_owned();
    while let Some(word) = words.next() {
        let shown = text(word);
        if shown == "--" {
            asked.rest.extend(words.cloned());
            break;
        }
        if let Some(name) = shown.strip_prefix("--") {
            let (name, value) = name.split_once('=').map_or((name, None), |(name, value)| {
                (name, Some(value.to_string()))
            });
            let flag = long
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, flag)| *flag)
                .ok_or_else(|| Fault::Misused(format!("--{name} は使えません")))?;
            if valued.contains(flag) {
                let value = match value {
                    Some(value) => value,
                    None => text(words.next().ok_or_else(|| missing(flag))?),
                };
                asked.values.push((flag, value));
            } else {
                asked.flags.push(flag);
            }
            continue;
        }
        let Some(letters) = shown.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
            asked.rest.push(word.clone());
            continue;
        };
        for (at, flag) in letters.char_indices() {
            if plain.contains(flag) {
                asked.flags.push(flag);
            } else if valued.contains(flag) {
                let after = &letters[at + flag.len_utf8()..];
                let value = if after.is_empty() {
                    text(words.next().ok_or_else(|| missing(flag))?)
                } else {
                    after.to_string()
                };
                asked.values.push((flag, value));
                break;
            } else {
                return Err(Fault::Misused(format!("-{flag} は使えません")));
            }
        }
    }
    Ok(asked)
}
