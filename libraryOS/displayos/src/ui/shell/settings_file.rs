//! The composition as a JSON file (`shell.json`): what `shell save` and the
//! settings view write, and what is read back at the next boot.
//!
//! The JSON form is the text form (`key = value` lines, `config.rs`) laid out
//! as objects: `theme.font = inter` is `"theme": {"font": "inter"}`, a
//! switch is `true` or `false`, a list is an array. Reading it turns it back
//! into those lines and reads them with `parse_shell_config`, so both forms
//! take exactly the same values and refuse the same ones. A composition
//! saved in the text form before (`shell.conf`) is still read.
//!
//! A composition whose panels compute something has two more members:
//! `programs` says in which file of the disk each panel's program lies, and
//! `before` holds the definitions those panels go back to (`programs.rs`).
//! Neither can make the composition itself unreadable.
//!
//! The reader takes what the writer writes and what a person may type
//! instead: any order of the members, white space, the escapes of JSON. It
//! refuses anything deeper or longer than a composition can be.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{self, Write as _};

use super::config::{ShellConfigErrorV1, ShellConfigV1, parse_shell_config, write_shell_config};
use super::custom::{ShellCustomPanelV1, parse_shell_custom_panel, write_shell_custom_panel};
use super::programs::{ShellSavedV1, ShellStoredV1};

/// What the file says it is, as its first member.
pub const SHELL_SETTINGS_FORMAT: &str = "kagiroi.dawn.settings.v1";
/// Bytes a settings file may have, and how deep its values may nest.
const MAX_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 4;

/// A JSON value as far as a composition uses one.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Bool(bool),
    /// A number as it was written (an integer: the composition has no other).
    Number(String),
    Text(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

fn refused(reason: &'static str) -> ShellConfigErrorV1 {
    ShellConfigErrorV1 { line: 0, reason }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn blank(&mut self) {
        while self
            .bytes
            .get(self.at)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.at += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        self.blank();
        if self.bytes.get(self.at) == Some(&byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn word(&mut self, word: &str) -> bool {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ShellConfigErrorV1> {
        if depth > MAX_DEPTH {
            return Err(refused("the settings nest deeper than a composition does"));
        }
        self.blank();
        match self.bytes.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                if self.take(b'}') {
                    return Ok(Value::Object(members));
                }
                loop {
                    self.blank();
                    let key = self.text()?;
                    if !self.take(b':') {
                        return Err(refused("expected `:` after a name"));
                    }
                    let value = self.value(depth + 1)?;
                    members.push((key, value));
                    if self.take(b',') {
                        continue;
                    }
                    if self.take(b'}') {
                        return Ok(Value::Object(members));
                    }
                    return Err(refused("expected `,` or `}`"));
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                if self.take(b']') {
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.take(b',') {
                        continue;
                    }
                    if self.take(b']') {
                        return Ok(Value::List(items));
                    }
                    return Err(refused("expected `,` or `]`"));
                }
            }
            Some(b'"') => self.text().map(Value::Text),
            Some(b't') if self.word("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.word("false") => Ok(Value::Bool(false)),
            Some(b'n') if self.word("null") => Ok(Value::Null),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                self.at += 1;
                while self.bytes.get(self.at).is_some_and(u8::is_ascii_digit) {
                    self.at += 1;
                }
                let number = core::str::from_utf8(&self.bytes[start..self.at])
                    .map_err(|_| refused("a number is not text"))?;
                if number == "-" {
                    return Err(refused("a number has no digits"));
                }
                Ok(Value::Number(String::from(number)))
            }
            _ => Err(refused("expected a value")),
        }
    }

    /// A string, its escapes read.
    fn text(&mut self) -> Result<String, ShellConfigErrorV1> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return Err(refused("expected a string"));
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = core::str::from_utf8(&self.bytes[self.at..])
                .map_err(|_| refused("the settings are not UTF-8"))?;
            let mut chars = rest.chars();
            let ch = chars.next().ok_or(refused("a string does not end"))?;
            self.at += ch.len_utf8();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let escape = chars.next().ok_or(refused("a string does not end"))?;
                    self.at += 1;
                    match escape {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut code = self.hex4()?;
                            if (0xD800..0xDC00).contains(&code) {
                                if !self.word("\\u") {
                                    return Err(refused("half of a character in a string"));
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return Err(refused("half of a character in a string"));
                                }
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                            }
                            out.push(
                                char::from_u32(code)
                                    .ok_or(refused("half of a character in a string"))?,
                            );
                        }
                        _ => return Err(refused("an escape JSON does not have")),
                    }
                }
                ch if (ch as u32) < 0x20 => {
                    return Err(refused("a control character in a string"));
                }
                ch => out.push(ch),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ShellConfigErrorV1> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .ok_or(refused("a string does not end"))?;
        let text = core::str::from_utf8(digits).map_err(|_| refused("a bad \\u escape"))?;
        let code = u32::from_str_radix(text, 16).map_err(|_| refused("a bad \\u escape"))?;
        self.at += 4;
        Ok(code)
    }
}

/// The value as it stands after `=` in the text form.
fn line_value(value: &Value) -> Result<String, ShellConfigErrorV1> {
    let plain = |text: &str| {
        if text.contains(['\n', '\r', '#']) {
            Err(refused("a value holds a line break or `#`"))
        } else {
            Ok(String::from(text))
        }
    };
    match value {
        Value::Bool(true) => Ok(String::from("on")),
        Value::Bool(false) => Ok(String::from("off")),
        Value::Number(number) => Ok(number.clone()),
        Value::Text(text) => plain(text),
        Value::List(items) => {
            let mut out = String::new();
            for (at, item) in items.iter().enumerate() {
                let Value::Text(text) = item else {
                    return Err(refused("a list holds names"));
                };
                if text.contains(',') {
                    return Err(refused("a name in a list holds `,`"));
                }
                if at > 0 {
                    out.push_str(", ");
                }
                out.push_str(&plain(text)?);
            }
            Ok(out)
        }
        Value::Null | Value::Object(_) => Err(refused("a value is missing or nested")),
    }
}

/// The groups of the JSON form and the prefix of their keys in the text
/// form; `theme` also holds the preset, as `preset`.
const GROUPS: [(&str, &str); 8] = [
    ("theme", "theme."),
    ("light_colors", "light."),
    ("prompt", "prompt."),
    ("ai", "ai."),
    ("dock", "dock."),
    ("custom", "custom."),
    ("apps", "app."),
    ("aliases", "alias."),
];

/// The members beside the composition: the definitions that panels with a
/// program go back to, and where the programs lie.
const BEFORE: &str = "before";
const PROGRAMS: &str = "programs";
/// In front of a panel's id in `programs`: the program it goes back to.
const BEFORE_PREFIX: &str = "before.";

/// Reads the composition in its JSON form.
pub fn parse_shell_settings_json(text: &str) -> Result<ShellConfigV1, ShellConfigErrorV1> {
    parse_shell_saved_json(text).map(|saved| saved.config)
}

/// The text members of `value`, when it is an object.
fn texts(value: &Value) -> impl Iterator<Item = (&str, &str)> {
    let members = match value {
        Value::Object(members) => members.as_slice(),
        _ => &[],
    };
    members.iter().filter_map(|(name, value)| match value {
        Value::Text(text) => Some((name.as_str(), text.as_str())),
        _ => None,
    })
}

/// Takes `programs` and `before` into `saved`. What cannot be read there is
/// left out: its panel is then one whose program did not come with it.
fn read_programs(saved: &mut ShellSavedV1, programs: &Value, before: &Value) {
    for (id, definition) in texts(before) {
        let slot = saved.config.custom.iter().position(|p| p.id.as_str() == id);
        if let (Some(slot), Ok(panel)) = (slot, parse_shell_custom_panel(id, definition)) {
            saved.before[slot] = panel;
        }
    }
    for (name, stored) in texts(programs) {
        let Some(stored) = ShellStoredV1::parse(stored) else {
            continue;
        };
        let (panels, id) = match name.strip_prefix(BEFORE_PREFIX) {
            Some(id) => (&mut saved.before, id),
            None => (&mut saved.config.custom, name),
        };
        if let Some(panel) = panels.iter_mut().find(|p| p.id.as_str() == id)
            && !panel.program.is_empty()
        {
            panel.code = stored.code;
            if saved.stored.iter().all(|other| other.code != stored.code) {
                saved.stored.push(stored);
            }
        }
    }
}

fn parse_shell_saved_json(text: &str) -> Result<ShellSavedV1, ShellConfigErrorV1> {
    if text.len() > MAX_BYTES {
        return Err(refused("the settings are longer than a composition can be"));
    }
    let mut reader = Reader {
        bytes: text.as_bytes(),
        at: 0,
    };
    let Value::Object(members) = reader.value(0)? else {
        return Err(refused("the settings are one JSON object"));
    };
    reader.blank();
    if reader.at != reader.bytes.len() {
        return Err(refused("something follows the settings"));
    }
    let mut lines = String::new();
    let (mut programs, mut before) = (&Value::Null, &Value::Null);
    for (key, value) in &members {
        if key == PROGRAMS {
            programs = value;
            continue;
        }
        if key == BEFORE {
            before = value;
            continue;
        }
        if key == "format" {
            if *value != Value::Text(String::from(SHELL_SETTINGS_FORMAT)) {
                return Err(refused("the settings are of another format"));
            }
            continue;
        }
        if let Some((_, prefix)) = GROUPS.iter().find(|(group, _)| group == key) {
            let Value::Object(inner) = value else {
                return Err(refused("a group of settings is an object"));
            };
            for (name, value) in inner {
                if name.is_empty() || name.contains(['=', '#', '\n', ' ']) {
                    return Err(refused("a setting's name holds what a name cannot"));
                }
                if key == "theme" && name == "preset" {
                    let _ = writeln!(lines, "theme = {}", line_value(value)?);
                } else {
                    let _ = writeln!(lines, "{prefix}{name} = {}", line_value(value)?);
                }
            }
            continue;
        }
        if key.is_empty() || key.contains(['=', '#', '\n', ' ', '.']) {
            return Err(refused("a setting's name holds what a name cannot"));
        }
        if matches!(value, Value::List(_)) && !LISTS.contains(&key.as_str()) {
            return Err(refused("a list where one value goes"));
        }
        let _ = writeln!(lines, "{key} = {}", line_value(value)?);
    }
    let mut saved = ShellSavedV1::of(parse_shell_config(&lines)?);
    read_programs(&mut saved, programs, before);
    Ok(saved)
}

/// Reads a saved composition in either form: JSON (`shell.json`), or the
/// text form of `shell.conf` that came before it.
pub fn parse_shell_settings(text: &str) -> Result<ShellConfigV1, ShellConfigErrorV1> {
    parse_shell_saved(text).map(|saved| saved.config)
}

/// `parse_shell_settings` with what was saved beside the composition.
pub fn parse_shell_saved(text: &str) -> Result<ShellSavedV1, ShellConfigErrorV1> {
    if text.trim_start().starts_with('{') {
        parse_shell_saved_json(text)
    } else {
        parse_shell_config(text).map(ShellSavedV1::of)
    }
}

pub(super) fn quoted(out: &mut impl fmt::Write, text: &str) -> fmt::Result {
    out.write_char('"')?;
    for ch in text.chars() {
        match ch {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            ch if (ch as u32) < 0x20 => write!(out, "\\u{:04x}", ch as u32)?,
            ch => out.write_char(ch)?,
        }
    }
    out.write_char('"')
}

/// Keys whose values are switches, and keys whose values are lists.
const SWITCHES: [&str; 10] = [
    "motion",
    "rail",
    "history",
    "toasts",
    "prompt.status",
    "prompt.time",
    "ai.badges",
    "ai.terminal",
    "cursor_blink",
    "dock.blocks",
];
const LISTS: [&str; 4] = ["tools", "panels", "dock.order", "dock.off"];

/// A value of the text form as JSON: a switch as a boolean, a list as an
/// array, a number of the look as a number, anything else as a string.
fn json_value(out: &mut impl fmt::Write, key: &str, value: &str) -> fmt::Result {
    if SWITCHES.contains(&key) && matches!(value, "on" | "off") {
        return out.write_str(if value == "on" { "true" } else { "false" });
    }
    if LISTS.contains(&key) {
        out.write_char('[')?;
        for (at, item) in value
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .enumerate()
        {
            if at > 0 {
                out.write_str(", ")?;
            }
            quoted(out, item)?;
        }
        return out.write_char(']');
    }
    let number = (key.starts_with("theme.") || key.starts_with("dock."))
        && !value.is_empty()
        && value.len() <= 3
        && value.bytes().all(|b| b.is_ascii_digit());
    if number {
        return out.write_str(value);
    }
    quoted(out, value)
}

/// Writes the composition in its JSON form; `parse_shell_settings` reads it
/// back to the same value.
pub fn write_shell_settings_json(cfg: &ShellConfigV1, out: &mut impl fmt::Write) -> fmt::Result {
    write_shell_saved_json(&ShellSavedV1::of(*cfg), out)
}

/// The members `before` and `programs`, each only when it says something.
fn write_programs(saved: &ShellSavedV1, out: &mut impl fmt::Write) -> fmt::Result {
    let config = saved.config.settled();
    let mut definitions = Vec::new();
    for panel in saved.before.iter().filter(|panel| panel.is_defined()) {
        let mut definition = String::new();
        write_shell_custom_panel(panel, &mut definition)?;
        definitions.push((String::from(panel.id.as_str()), definition));
    }
    let stored = |prefix: &'static str, panel: &ShellCustomPanelV1| {
        let stored = saved.stored_as(panel.code)?;
        Some((
            alloc::format!("{prefix}{}", panel.id.as_str()),
            stored.text(),
        ))
    };
    let programs: Vec<(String, String)> = config
        .custom
        .iter()
        .filter_map(|panel| stored("", panel))
        .chain(saved.before.iter().filter_map(|p| stored(BEFORE_PREFIX, p)))
        .collect();
    for (group, members) in [(BEFORE, definitions), (PROGRAMS, programs)] {
        if members.is_empty() {
            continue;
        }
        out.write_str(",\n  ")?;
        quoted(out, group)?;
        out.write_str(": {")?;
        for (at, (name, value)) in members.iter().enumerate() {
            out.write_str(if at == 0 { "\n    " } else { ",\n    " })?;
            quoted(out, name)?;
            out.write_str(": ")?;
            quoted(out, value)?;
        }
        out.write_str("\n  }")?;
    }
    Ok(())
}

/// `write_shell_settings_json` with what is saved beside the composition.
pub(super) fn write_shell_saved_json(
    saved: &ShellSavedV1,
    out: &mut impl fmt::Write,
) -> fmt::Result {
    let cfg = &saved.config;
    let mut text = String::new();
    write_shell_config(cfg, &mut text)?;
    let pairs: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect();
    out.write_str("{\n  \"format\": ")?;
    quoted(out, SHELL_SETTINGS_FORMAT)?;
    // The plain settings first, in the order the text form has them.
    for (key, value) in &pairs {
        let grouped = *key == "theme" || GROUPS.iter().any(|(_, prefix)| key.starts_with(prefix));
        if grouped {
            continue;
        }
        out.write_str(",\n  ")?;
        quoted(out, key)?;
        out.write_str(": ")?;
        json_value(out, key, value)?;
    }
    // Then each group that has something, as an object.
    for (group, prefix) in GROUPS {
        let mut members: Vec<(&str, &str, &str)> = pairs
            .iter()
            .filter_map(|(key, value)| key.strip_prefix(prefix).map(|name| (name, *key, *value)))
            .collect();
        if group == "theme"
            && let Some((_, preset)) = pairs.iter().find(|(key, _)| *key == "theme")
        {
            members.insert(0, ("preset", "theme", preset));
        }
        if members.is_empty() {
            continue;
        }
        out.write_str(",\n  ")?;
        quoted(out, group)?;
        out.write_str(": {")?;
        for (at, (name, key, value)) in members.iter().enumerate() {
            out.write_str(if at == 0 { "\n    " } else { ",\n    " })?;
            quoted(out, name)?;
            out.write_str(": ")?;
            json_value(out, key, value)?;
        }
        out.write_str("\n  }")?;
    }
    write_programs(saved, out)?;
    out.write_str("\n}\n")
}
