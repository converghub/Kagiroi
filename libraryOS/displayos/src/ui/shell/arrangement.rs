//! How the terminals stand: the panes the work area is split into and the
//! order of the tabs, as they are saved with the composition and come back
//! after a restart.
//!
//! ```text
//! panes = columns 500 terminal rows 400 terminal2 terminal3
//! tabs = terminal3, terminal2
//! ```
//!
//! A pane line is a tree written from the outside in: `columns` or `rows`,
//! the share of the first part in thousandths, then both parts. Only
//! terminals are named, by their number: what an app shows is the app's to
//! bring back. Neither line is written for one work area with one terminal.

use core::fmt;

use super::panes::{SHELL_MAX_PANES, ShellPaneV1, ShellPanesV1};

/// The terminals there are beside the first: numbers 2, 3 and 4.
pub const SHELL_MORE_TERMINALS: usize = 3;

/// The arrangement of the terminals. Windows stand in `panes` and `tabs` by
/// the number of their terminal (2 to 4), not by a window's id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellArrangementV1 {
    pub panes: Option<ShellPanesV1>,
    /// The terminals that were open beside the first, in the order of their
    /// tabs; 0 for none.
    pub tabs: [u16; SHELL_MORE_TERMINALS],
}

impl ShellArrangementV1 {
    pub const NONE: Self = Self {
        panes: None,
        tabs: [0; SHELL_MORE_TERMINALS],
    };

    /// The terminals it names beside the first: those of the tabs in their
    /// order, then those only a pane names.
    pub fn terminals(&self) -> impl Iterator<Item = u16> + '_ {
        let in_panes = self
            .panes
            .iter()
            .flat_map(|panes| panes.leaves())
            .filter_map(|leaf| match leaf {
                Some(ShellPaneV1::Window(number)) => Some(number),
                _ => None,
            });
        let tabs = self.tabs.iter().copied().filter(|number| *number != 0);
        tabs.chain(in_panes.filter(|number| !self.tabs.contains(number)))
    }

    /// True when a pane shows terminal `number`.
    pub fn in_pane(&self, number: u16) -> bool {
        self.panes
            .is_some_and(|panes| panes.has(ShellPaneV1::Window(number)))
    }
}

struct Name(ShellPaneV1);

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ShellPaneV1::Terminal => f.write_str("terminal"),
            ShellPaneV1::Window(number) => write!(f, "terminal{number}"),
        }
    }
}

fn named(name: &str) -> Option<ShellPaneV1> {
    Some(match name {
        "terminal" => ShellPaneV1::Terminal,
        "terminal2" => ShellPaneV1::Window(2),
        "terminal3" => ShellPaneV1::Window(3),
        "terminal4" => ShellPaneV1::Window(4),
        _ => return None,
    })
}

const PANES: &str = "panes are columns or rows, a share from 200 to 800, and two parts, each a terminal or again panes";

/// Reads a `panes` line.
pub fn parse_shell_panes(value: &str) -> Result<ShellPanesV1, &'static str> {
    let panes = ShellPanesV1::read(&mut value.split_whitespace(), &named).ok_or(PANES)?;
    let leaves = panes.leaves();
    for (at, leaf) in leaves.iter().enumerate() {
        if leaf.is_some() && leaves[..at].contains(leaf) {
            return Err("a terminal has two panes");
        }
    }
    Ok(panes)
}

/// Reads a `tabs` line.
pub fn parse_shell_tabs(value: &str) -> Result<[u16; SHELL_MORE_TERMINALS], &'static str> {
    let mut tabs = [0; SHELL_MORE_TERMINALS];
    let mut n = 0;
    for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let Some(ShellPaneV1::Window(number)) = named(name) else {
            return Err("tabs are terminal2, terminal3 and terminal4");
        };
        if tabs.contains(&number) {
            return Err("a tab is listed twice");
        }
        // Three different ones are all there are.
        tabs[n] = number;
        n += 1;
    }
    Ok(tabs)
}

/// Writes the lines an arrangement has.
pub fn write_shell_arrangement(
    arrangement: &ShellArrangementV1,
    out: &mut impl fmt::Write,
) -> fmt::Result {
    if let Some(panes) = arrangement.panes {
        debug_assert!(panes.count() <= SHELL_MAX_PANES);
        out.write_str("panes =")?;
        panes.write(out, |out, shows| write!(out, " {}", Name(shows)))?;
        out.write_str("\n")?;
    }
    let mut first = true;
    for number in arrangement.tabs.into_iter().filter(|number| *number != 0) {
        out.write_str(if first { "tabs = " } else { ", " })?;
        write!(out, "{}", Name(ShellPaneV1::Window(number)))?;
        first = false;
    }
    if !first {
        out.write_str("\n")?;
    }
    Ok(())
}
