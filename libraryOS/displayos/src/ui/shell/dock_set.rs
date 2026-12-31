//! How the person set the dock of a desk: where it stands, how large its
//! signs are, and which stand on it in what order. Part of the composition,
//! so it is saved with it and can be taken back like the rest of it.

use super::alloc::vec::Vec;
use super::app_dock::{SHELL_DOCK_GROWS, SHELL_DOCK_SIZES, ShellDockKeyV1};
use super::home::ShellDockPlaceV1;
use core::fmt;

/// What the words of a list take at most, with a comma after each. Two dozen
/// signs with names of a usual length; what finds no room stands behind the
/// others, in the usual order.
const WORDS: usize = 223;

/// Signs in an order, each at most once. Kept as the text they are saved as:
/// a composition is copied for every step that can be taken back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellDockListV1 {
    len: u8,
    words: [u8; WORDS],
}

impl fmt::Debug for ShellDockListV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.words()).finish()
    }
}

impl ShellDockListV1 {
    pub const EMPTY: Self = Self {
        len: 0,
        words: [0; WORDS],
    };

    /// Those of `keys` that can be kept, as long as there is room.
    pub fn of(keys: &[ShellDockKeyV1]) -> Self {
        let mut out = Self::EMPTY;
        for key in keys {
            let _ = out.add(*key);
        }
        out
    }

    fn words(&self) -> impl Iterator<Item = &str> + '_ {
        core::str::from_utf8(&self.words[..usize::from(self.len)])
            .unwrap_or("")
            .split_terminator(',')
    }

    pub fn iter(&self) -> impl Iterator<Item = ShellDockKeyV1> + '_ {
        self.words().filter_map(ShellDockKeyV1::from_word)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn has(&self, key: ShellDockKeyV1) -> bool {
        key.word()
            .is_some_and(|word| self.words().any(|own| own == word))
    }

    /// False when it has no room left, or the key is none that is kept.
    fn add(&mut self, key: ShellDockKeyV1) -> bool {
        if self.has(key) {
            return true;
        }
        let Some(word) = key.word() else {
            return false;
        };
        let from = usize::from(self.len);
        let to = from + word.len();
        if to >= WORDS {
            return false;
        }
        self.words[from..to].copy_from_slice(word.as_bytes());
        self.words[to] = b',';
        self.len = to as u8 + 1;
        true
    }

    fn drop(&mut self, key: ShellDockKeyV1) {
        let left: Vec<ShellDockKeyV1> = self.iter().filter(|own| *own != key).collect();
        *self = Self::of(&left);
    }

    fn parse(text: &str) -> Result<Self, &'static str> {
        let mut out = Self::EMPTY;
        for word in text
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty())
        {
            let key = ShellDockKeyV1::from_word(word).ok_or(
                "the dock lists @files, @shelf, @terminal, @settings, @notes and names of packages",
            )?;
            if out.has(key) {
                return Err("the dock lists something twice");
            }
            if !out.add(key) {
                return Err("the dock has no room for that many signs");
            }
        }
        Ok(out)
    }

    fn write(&self, out: &mut impl fmt::Write) -> fmt::Result {
        for (at, word) in self.words().enumerate() {
            out.write_str(if at == 0 { " " } else { ", " })?;
            out.write_str(word)?;
        }
        Ok(())
    }
}

/// When the dock is on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellDockShowV1 {
    /// Always; the work area keeps clear of it.
    #[default]
    Always,
    /// While the pointer is at its edge of the screen.
    Edge,
    /// Never.
    Never,
}

impl ShellDockShowV1 {
    pub const ALL: [Self; 3] = [Self::Always, Self::Edge, Self::Never];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Edge => "edge",
            Self::Never => "never",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Always => "いつも出す",
            Self::Edge => "マウスを端に寄せたら出す",
            Self::Never => "出さない",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDockSetV1 {
    pub place: ShellDockPlaceV1,
    /// The side of a sign, in the shell's units.
    pub size: u8,
    /// How large the sign under the pointer is, in percent of the others;
    /// 100 when none grows.
    pub grow: u8,
    pub show: ShellDockShowV1,
    /// Each sign stands on a block of its own.
    pub blocks: bool,
    /// The signs in the person's order; empty for the usual one.
    pub order: ShellDockListV1,
    /// What the person took off the dock.
    pub off: ShellDockListV1,
}

impl Default for ShellDockSetV1 {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// How large a sign grows when it does.
pub const SHELL_DOCK_GROW: u8 = 180;

impl ShellDockSetV1 {
    pub const DEFAULT: Self = Self {
        place: ShellDockPlaceV1::Bottom,
        size: 56,
        grow: SHELL_DOCK_GROW,
        show: ShellDockShowV1::Always,
        blocks: true,
        order: ShellDockListV1::EMPTY,
        off: ShellDockListV1::EMPTY,
    };

    pub fn is_valid(&self) -> bool {
        SHELL_DOCK_SIZES.contains(&self.size)
            && (self.grow == 100 || SHELL_DOCK_GROWS.contains(&self.grow))
            && self.order.iter().all(|key| !self.off.has(key))
    }

    /// What stands on the dock, of the `programs` there are: the person's
    /// order first, then what is new, in the usual one.
    pub fn arranged(&self, programs: impl Iterator<Item = ShellDockKeyV1>) -> Vec<ShellDockKeyV1> {
        let mut there = Vec::from([ShellDockKeyV1::Files, ShellDockKeyV1::Shelf]);
        there.extend(programs);
        // These are there only when the person kept them.
        there.extend(
            self.order
                .iter()
                .filter(|key| *key == ShellDockKeyV1::Notes),
        );
        there.extend([ShellDockKeyV1::Terminal, ShellDockKeyV1::Settings]);
        let mut out: Vec<ShellDockKeyV1> = self
            .order
            .iter()
            .filter(|key| there.contains(key))
            .collect();
        for key in there {
            if !out.contains(&key) && !self.off.has(key) {
                out.push(key);
            }
        }
        out
    }

    /// With the signs in this order.
    pub fn ordered(mut self, keys: &[ShellDockKeyV1]) -> Self {
        self.order = ShellDockListV1::of(keys);
        for key in keys {
            self.off.drop(*key);
        }
        self
    }

    /// With `key` kept on the dock, or taken off it. `shown` is what stands
    /// on it now.
    pub fn with_kept(mut self, key: ShellDockKeyV1, kept: bool, shown: &[ShellDockKeyV1]) -> Self {
        let by_hand = key == ShellDockKeyV1::Notes;
        if kept {
            self.off.drop(key);
            if by_hand && !self.order.has(key) {
                // It stands before the terminal, where it was while it ran.
                let mut order = shown.to_vec();
                order.retain(|own| *own != key);
                let terminal = order
                    .iter()
                    .position(|own| *own == ShellDockKeyV1::Terminal);
                order.insert(terminal.unwrap_or(order.len()), key);
                self.order = ShellDockListV1::of(&order);
            } else if !self.order.is_empty() {
                let _ = self.order.add(key);
            }
        } else if by_hand || self.off.add(key) {
            let left: Vec<ShellDockKeyV1> =
                shown.iter().copied().filter(|own| *own != key).collect();
            if self.order.is_empty() {
                return self;
            }
            self.order = ShellDockListV1::of(&left);
        }
        self
    }

    /// Takes the setting `name` of the composition's text (`dock.<name>`).
    pub(super) fn take(&mut self, name: &str, value: &str) -> Result<(), &'static str> {
        let switch = |on: &str| match on {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err("dock.blocks is on or off"),
        };
        let number = |value: &str| value.parse::<u8>().ok();
        match name {
            "place" => {
                self.place = match value {
                    "left" => ShellDockPlaceV1::Left,
                    "bottom" => ShellDockPlaceV1::Bottom,
                    "right" => ShellDockPlaceV1::Right,
                    _ => return Err("dock.place is left, bottom or right"),
                }
            }
            "size" => {
                self.size = number(value)
                    .filter(|size| SHELL_DOCK_SIZES.contains(size))
                    .ok_or("dock.size is 38 to 76")?;
            }
            "grow" => {
                self.grow = number(value)
                    .filter(|grow| *grow == 100 || SHELL_DOCK_GROWS.contains(grow))
                    .ok_or("dock.grow is 100, or 120 to 220")?;
            }
            "show" => {
                self.show = ShellDockShowV1::ALL
                    .into_iter()
                    .find(|show| show.name() == value)
                    .ok_or("dock.show is always, edge or never")?;
            }
            "blocks" => self.blocks = switch(value)?,
            "order" => self.order = ShellDockListV1::parse(value)?,
            "off" => self.off = ShellDockListV1::parse(value)?,
            _ => return Err("unknown setting of the dock"),
        }
        if self.order.iter().any(|key| self.off.has(key)) {
            return Err("the dock keeps a sign that is taken off it");
        }
        Ok(())
    }

    /// Writes what differs from the default, as lines of the composition's
    /// text: a build from before the dock refuses the keys.
    pub(super) fn write(&self, out: &mut impl fmt::Write) -> fmt::Result {
        let usual = Self::DEFAULT;
        let on = |on: bool| if on { "on" } else { "off" };
        if self.place != usual.place {
            let place = match self.place {
                ShellDockPlaceV1::Left => "left",
                ShellDockPlaceV1::Bottom => "bottom",
                ShellDockPlaceV1::Right => "right",
            };
            writeln!(out, "dock.place = {place}")?;
        }
        if self.size != usual.size {
            writeln!(out, "dock.size = {}", self.size)?;
        }
        if self.grow != usual.grow {
            writeln!(out, "dock.grow = {}", self.grow)?;
        }
        if self.show != usual.show {
            writeln!(out, "dock.show = {}", self.show.name())?;
        }
        if self.blocks != usual.blocks {
            writeln!(out, "dock.blocks = {}", on(self.blocks))?;
        }
        for (name, list) in [("order", &self.order), ("off", &self.off)] {
            if !list.is_empty() {
                write!(out, "dock.{name} =")?;
                list.write(out)?;
                out.write_str("\n")?;
            }
        }
        Ok(())
    }
}
