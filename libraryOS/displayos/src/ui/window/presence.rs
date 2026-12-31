//! Which windows are open, and the order the keyboard goes through them in.
//! Pure, so host tests include it by path.

/// What the window manager knows of a window, as far as it decides whether
/// the window is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// Its client or its owner is gone; only its place in the list is left.
    pub retired: bool,
    pub visible: bool,
    /// It is a tile of the work area, in view or stepped back.
    pub maximized: bool,
    /// The user put it behind its tab.
    pub minimized: bool,
    /// It stepped aside for a view that fills the work area.
    pub aside: bool,
    /// A client owns it: the client decides when it closes.
    pub owned: bool,
}

impl Presence {
    /// True while the window is listed, with its tab and its card. A window
    /// that is only out of view is open: what it shows and the program or
    /// terminal behind it stay. A window of the window manager's own that
    /// is out of view for no such reason is not.
    pub const fn is_open(self) -> bool {
        !self.retired
            && (self.visible || self.maximized || self.minimized || self.aside || self.owned)
    }
}

/// Where something that is open stands on a lap of Alt+Tab, the lowest
/// first; `None` stands for a page of the work area. What had the keyboard
/// last comes first (`recent`, the latest in front), so that one press goes
/// to the one before and the next press back. What was put away comes after
/// all that is out.
pub fn place_on_lap(id: Option<u16>, away: bool, recent: &[Option<u16>]) -> (bool, usize) {
    let used = recent.iter().position(|was| *was == id);
    (away, used.unwrap_or(recent.len()))
}

/// The window of the `n`th tab, counted from 1: the desktop's (the first
/// terminal's) is the first. `None` when there is no such tab.
pub fn nth_window(order: &[u16], desktop: u16, n: usize) -> Option<u16> {
    lap(order, desktop).nth(n.checked_sub(1)?)
}

fn lap(order: &[u16], desktop: u16) -> impl Iterator<Item = u16> + '_ {
    core::iter::once(desktop).chain(
        order
            .iter()
            .copied()
            .filter(move |id| *id != 0 && *id != desktop),
    )
}
