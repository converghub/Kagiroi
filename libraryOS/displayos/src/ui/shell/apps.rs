//! The user's launch list: things the command palette can start, each a
//! title and the command line that starts it.
//!
//! A launch entry is data of the composition. The shell does not start
//! anything itself: picking an entry hands its command line back to the
//! caller (`ShellOutcomeV1::run`), who gives it to the terminal exactly as if
//! it had been typed there. Whatever decides whether a command may run
//! decides it for these lines too.
//!
//! Text form, one line per entry:
//!
//! ```text
//! app.files = Files | spawn-elf /bin/files
//! ```

use core::fmt;

use super::custom::ShellNameV1;

/// Launch entries a composition can hold.
pub const SHELL_APP_SLOTS: usize = 8;
/// Longest command line of a launch entry, or typed into the palette.
pub const SHELL_COMMAND_MAX: usize = 160;

const ID_MAX: usize = 12;
const TITLE_MAX: usize = 24;

/// A command line for the terminal: printable text without the comment sign
/// of the text form, ASCII when it is kept there, and no blanks at its ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellCommandV1 {
    len: u8,
    bytes: [u8; SHELL_COMMAND_MAX],
}

impl ShellCommandV1 {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; SHELL_COMMAND_MAX],
    };

    /// `None` unless `s`, blanks at its ends aside, is 1 to
    /// `SHELL_COMMAND_MAX` printable ASCII characters without `#`.
    pub fn new(s: &str) -> Option<Self> {
        if !s.is_ascii() || s.trim().bytes().any(|b| b.is_ascii_control()) {
            return None;
        }
        Self::typed(s)
    }

    /// A command line typed for now and not kept in the text form: like
    /// `new`, but any printable text. `None` when it is too long.
    pub fn typed(s: &str) -> Option<Self> {
        let s = s.trim();
        let plain = !s.chars().any(|ch| ch.is_control() || ch == '#');
        if s.is_empty() || s.len() > SHELL_COMMAND_MAX || !plain {
            return None;
        }
        let mut out = Self::EMPTY;
        out.bytes[..s.len()].copy_from_slice(s.as_bytes());
        out.len = s.len() as u8;
        Some(out)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether this one line asks for a program with a window of its own, by
    /// the way it is written: what the Start panel and the shelf open. A
    /// line that joins commands or writes to a file is the terminal's.
    pub fn opens_window(&self) -> bool {
        let line = self.as_str();
        (line.starts_with("open ") || line.starts_with("pkg run "))
            && !line.contains([';', '|', '&', '<', '>', '$', '`', '"', '\'', '\\'])
    }
}

impl fmt::Debug for ShellCommandV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// One launch entry. A free slot has an empty id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellAppV1 {
    pub id: ShellNameV1,
    pub title: ShellNameV1,
    pub command: ShellCommandV1,
}

impl ShellAppV1 {
    pub const EMPTY: Self = Self {
        id: ShellNameV1::EMPTY,
        title: ShellNameV1::EMPTY,
        command: ShellCommandV1::EMPTY,
    };

    pub const fn is_defined(&self) -> bool {
        !self.id.is_empty()
    }
}

/// Something the system itself has to start, offered by the palette beside
/// the person's own entries: its title and the line that starts it. The
/// caller reads the list once and gives it to the palette as it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellOfferV1 {
    pub title: ShellNameV1,
    pub command: ShellCommandV1,
}

impl ShellOfferV1 {
    /// `None` when the title cannot be shown (a name's rules apply).
    pub fn new(title: &str, command: ShellCommandV1) -> Option<Self> {
        let title = ShellNameV1::new(title.trim(), TITLE_MAX)?;
        Some(Self { title, command })
    }
}

/// Reads the definition of the launch entry `id`: `<title> | <command>`.
pub fn parse_shell_app(id: &str, definition: &str) -> Result<ShellAppV1, &'static str> {
    let id_ok = id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let id = ShellNameV1::new(id, ID_MAX)
        .filter(|_| id_ok)
        .ok_or("id は 1〜12 文字の英数字か _ です")?;
    let (title, command) = definition
        .split_once('|')
        .ok_or("題名とコマンドを | で区切ってください（例: Notes | note list）")?;
    let title = ShellNameV1::new(title.trim(), TITLE_MAX)
        .ok_or("題名は 1〜24 バイト（日本語なら 8 文字まで）で、| : # は使えません")?;
    let command =
        ShellCommandV1::new(command).ok_or("コマンドは 1〜160 バイトで、# は使えません")?;
    Ok(ShellAppV1 { id, title, command })
}

/// Writes the definition `parse_shell_app` reads back.
pub fn write_shell_app(app: &ShellAppV1, out: &mut impl fmt::Write) -> fmt::Result {
    write!(out, "{} | {}", app.title.as_str(), app.command.as_str())
}
