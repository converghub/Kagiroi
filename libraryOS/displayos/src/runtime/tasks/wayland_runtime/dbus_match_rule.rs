//! The supported match keys have one parser for installation and removal.
//! Equality compares decoded values; spelling, whitespace and key order do not
//! identify a subscription. Unsupported keys fail rather than become wildcards.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DbusMatchRule {
    pub(super) msg_type: Option<u8>,
    pub(super) sender: Option<String>,
    pub(super) interface: Option<String>,
    pub(super) member: Option<String>,
    pub(super) path: Option<String>,
    pub(super) destination: Option<String>,
    pub(super) arg0: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DbusMatchError {
    Syntax,
    UnsupportedKey,
    DuplicateKey,
    InvalidValue,
    NotFound,
}

impl DbusMatchError {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::NotFound => "org.freedesktop.DBus.Error.MatchRuleNotFound",
            _ => "org.freedesktop.DBus.Error.MatchRuleInvalid",
        }
    }

    pub(super) fn detail(self) -> &'static str {
        match self {
            Self::Syntax => "Malformed match rule",
            Self::UnsupportedKey => "Unsupported match key",
            Self::DuplicateKey => "Duplicate match key",
            Self::InvalidValue => "Invalid match value",
            Self::NotFound => "Match rule is not installed on this connection",
        }
    }
}

fn trim_space(value: &str) -> &str {
    value.trim_matches(|ch: char| ch.is_ascii_whitespace())
}

fn decode_value(raw: &str) -> Result<String, DbusMatchError> {
    let mut value = String::new();
    let mut quoted = false;
    let mut chars = trim_space(raw).chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => quoted = !quoted,
            '\\' if !quoted && chars.peek() == Some(&'\'') => {
                let _ = chars.next();
                value.push('\'');
            }
            _ => value.push(ch),
        }
    }
    if quoted {
        Err(DbusMatchError::Syntax)
    } else {
        Ok(value)
    }
}

fn valid_component(value: &str, allow_hyphen: bool, allow_initial_digit: bool) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let allowed =
        |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || (allow_hyphen && byte == b'-');
    allowed(first) && (allow_initial_digit || !first.is_ascii_digit()) && bytes.all(allowed)
}

fn valid_dotted_name(value: &str, bus_name: bool, unique: bool) -> bool {
    if value.len() > 255 || !value.contains('.') {
        return false;
    }
    value
        .split('.')
        .all(|part| valid_component(part, bus_name, unique))
}

fn valid_bus_name(value: &str) -> bool {
    if value.len() > 255 {
        return false;
    }
    match value.strip_prefix(':') {
        Some(unique) => valid_dotted_name(unique, true, true),
        None => valid_dotted_name(value, true, false),
    }
}

fn valid_path(value: &str) -> bool {
    value == "/"
        || value.strip_prefix('/').is_some_and(|tail| {
            tail.split('/').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
        })
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), DbusMatchError> {
    if slot.is_some() {
        return Err(DbusMatchError::DuplicateKey);
    }
    *slot = Some(value);
    Ok(())
}

fn parse_pair(rule: &mut DbusMatchRule, pair: &str) -> Result<(), DbusMatchError> {
    let (key, raw_value) = trim_space(pair)
        .split_once('=')
        .ok_or(DbusMatchError::Syntax)?;
    let value = decode_value(raw_value)?;
    let invalid = DbusMatchError::InvalidValue;
    match trim_space(key) {
        "type" => {
            let msg_type = match value.as_str() {
                "method_call" => 1,
                "method_return" => 2,
                "error" => 3,
                "signal" => 4,
                _ => return Err(invalid),
            };
            set_once(&mut rule.msg_type, msg_type)
        }
        "sender" if valid_bus_name(&value) => set_once(&mut rule.sender, value),
        "interface" if valid_dotted_name(&value, false, false) => {
            set_once(&mut rule.interface, value)
        }
        "member" if value.len() <= 255 && valid_component(&value, false, false) => {
            set_once(&mut rule.member, value)
        }
        "path" if valid_path(&value) => set_once(&mut rule.path, value),
        "destination"
            if value.len() <= 255
                && value
                    .strip_prefix(':')
                    .is_some_and(|name| valid_dotted_name(name, true, true)) =>
        {
            set_once(&mut rule.destination, value)
        }
        "arg0" => set_once(&mut rule.arg0, value),
        "sender" | "interface" | "member" | "path" | "destination" => Err(invalid),
        "" => Err(DbusMatchError::Syntax),
        _ => Err(DbusMatchError::UnsupportedKey),
    }
}

pub(super) fn dbus_parse_match_rule(raw: &str) -> Result<DbusMatchRule, DbusMatchError> {
    if raw.contains('\0') {
        return Err(DbusMatchError::Syntax);
    }
    let raw = trim_space(raw);
    let mut rule = DbusMatchRule::default();
    if raw.is_empty() {
        return Ok(rule);
    }
    let mut quoted = false;
    let mut start = 0;
    let mut chars = raw.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '\'' => quoted = !quoted,
            '\\' if !quoted && chars.peek().is_some_and(|(_, next)| *next == '\'') => {
                let _ = chars.next();
            }
            ',' if !quoted => {
                parse_pair(&mut rule, &raw[start..offset])?;
                start = offset + 1;
            }
            _ => {}
        }
    }
    if quoted {
        return Err(DbusMatchError::Syntax);
    }
    parse_pair(&mut rule, &raw[start..])?;
    Ok(rule)
}

pub(super) fn dbus_add_match_rule(
    registry: &mut BTreeMap<u32, Vec<DbusMatchRule>>,
    owner: u32,
    raw: &str,
) -> Result<DbusMatchRule, DbusMatchError> {
    let rule = dbus_parse_match_rule(raw)?;
    registry.entry(owner).or_default().push(rule.clone());
    Ok(rule)
}

pub(super) fn dbus_remove_match_rule(
    registry: &mut BTreeMap<u32, Vec<DbusMatchRule>>,
    owner: u32,
    raw: &str,
) -> Result<(), DbusMatchError> {
    let requested = dbus_parse_match_rule(raw)?;
    let rules = registry.get_mut(&owner).ok_or(DbusMatchError::NotFound)?;
    let position = rules
        .iter()
        .position(|rule| rule == &requested)
        .ok_or(DbusMatchError::NotFound)?;
    rules.remove(position);
    if rules.is_empty() {
        registry.remove(&owner);
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) struct DbusSignalMatch<'a> {
    pub(super) msg_type: u8,
    pub(super) sender: &'a str,
    pub(super) interface: &'a str,
    pub(super) member: &'a str,
    pub(super) path: &'a str,
    pub(super) destination: Option<&'a str>,
    pub(super) arg0: Option<&'a str>,
}

pub(super) fn dbus_signal_rule_matches(rule: &DbusMatchRule, message: DbusSignalMatch<'_>) -> bool {
    rule.msg_type
        .is_none_or(|expected| expected == message.msg_type)
        && rule
            .sender
            .as_ref()
            .is_none_or(|expected| expected == message.sender)
        && rule
            .interface
            .as_ref()
            .is_none_or(|expected| expected == message.interface)
        && rule
            .member
            .as_ref()
            .is_none_or(|expected| expected == message.member)
        && rule
            .path
            .as_ref()
            .is_none_or(|expected| expected == message.path)
        && rule
            .destination
            .as_ref()
            .is_none_or(|expected| message.destination.is_some_and(|actual| expected == actual))
        && rule
            .arg0
            .as_ref()
            .is_none_or(|expected| message.arg0.is_some_and(|actual| expected == actual))
}
