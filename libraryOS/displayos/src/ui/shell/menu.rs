//! The menu a press of the right button opens: what can be done with the
//! tab, the terminal, the window or the panel that was pressed.
//!
//! Everything here is a pure function. Which entries a menu has follows from
//! what was pressed and what is known of it; what an entry does is one of
//! the palette's actions, or a key the terminal knows. The compositor places
//! the menu's image over the windows as it does a carried tab's
//! (`carry.rs`), so a menu is never under the window it belongs to.

use super::carry::{self, ShellCarryImageV1};
use super::config::ShellPanelKindV1;
use super::layout::ShellRect;
use super::paint::{self, Rgb};
use super::palette::ShellActionV1;
use super::panes::ShellSplitSideV1;
use super::pointer::ShellViewV1;
use super::scale::{to_px, to_units};
use super::theme::ShellThemeV1;
use super::widgets::{self, Touch};

/// Most entries a menu has.
pub const SHELL_MENU_ITEMS: usize = 9;
const ROW_H: i32 = 28;
const PAD: i32 = 6;
const MIN_W: i32 = 168;
const MAX_W: i32 = 300;
/// Between an entry's words and the key that does the same.
const KEY_GAP: i32 = 16;
/// From a row's ends to its words, and to its key (`widgets::list_row`).
const INSET: i32 = 12;
/// What the image has around the menu: its shadow (`widgets::sheet`).
const SIDE: i32 = 10;
const ABOVE: i32 = 4;
const BELOW: i32 = 16;

/// What the right button went down on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMenuTargetV1 {
    /// A tab, a card of the windows view or a title bar: the terminal's
    /// (`None`) or a window's.
    Tab(Option<u16>),
    /// The text of a terminal: the first one's (`None`) or one in a window.
    Terminal(Option<u16>),
    Panel(ShellPanelKindV1),
}

/// What a menu has to know to say what can be done now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellMenuAboutV1 {
    /// Text is selected in the terminal that was pressed.
    pub selected: bool,
    /// There is text to paste.
    pub clipboard: bool,
    /// The work area is split.
    pub paned: bool,
    /// The window is a tile of the work area.
    pub tiled: bool,
    /// The window is behind its tab.
    pub minimized: bool,
    /// The panels are being edited.
    pub editing: bool,
    /// The window has the keyboard: F6 and Alt+F4 act on it.
    pub focused: bool,
}

/// What an entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMenuDoV1 {
    Copy,
    Paste,
    /// Bring the window to the front with the keyboard.
    Show(u16),
    Act(ShellActionV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMenuItemV1 {
    pub label: &'static str,
    pub does: ShellMenuDoV1,
    /// False for an entry that has nothing to act on now: it is shown, so
    /// that the menu keeps its shape, and cannot be chosen.
    pub enabled: bool,
    /// The key that does the same now, shown at the entry's right end.
    pub key: Option<&'static str>,
}

/// An open menu: its entries, and the one the pointer or the keyboard is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMenuV1 {
    items: [Option<ShellMenuItemV1>; SHELL_MENU_ITEMS],
    pub chosen: Option<u8>,
}

impl ShellMenuV1 {
    pub fn items(&self) -> impl Iterator<Item = ShellMenuItemV1> + '_ {
        self.items.iter().flatten().copied()
    }

    fn count(&self) -> i32 {
        self.items().count() as i32
    }

    /// What choosing entry `at` does; `None` for an entry that cannot be.
    pub fn does(&self, at: u8) -> Option<ShellMenuDoV1> {
        self.items()
            .nth(at as usize)
            .filter(|item| item.enabled)
            .map(|item| item.does)
    }

    /// The menu with the next entry that can be chosen, up or down.
    pub fn moved(mut self, by: i32) -> Self {
        let count = self.count();
        let mut at = match self.chosen {
            Some(at) => i32::from(at),
            None if by > 0 => -1,
            None => 0,
        };
        for _ in 0..count {
            at = (at + by).rem_euclid(count);
            if self.does(at as u8).is_some() {
                self.chosen = Some(at as u8);
                break;
            }
        }
        self
    }

    /// The size of the menu's image in the look `th`, shadow included, in
    /// device pixels: what `image` gives.
    pub fn size(&self, th: &ShellThemeV1) -> (i32, i32) {
        let size = self.size_in_units(th);
        (to_px(size.0), to_px(size.1))
    }

    /// The menu's size in the shell's own units. An entry with a key has
    /// room for the key's cap beside its words.
    fn size_in_units(&self, th: &ShellThemeV1) -> (i32, i32) {
        let style = th.text(13, [0; 3]);
        let widest = self
            .items()
            .map(|item| paint::measure(item.label, style) + key_room(th, item.key))
            .max()
            .unwrap_or(0);
        (
            (widest + PAD * 2 + INSET * 2).clamp(MIN_W, MAX_W) + SIDE * 2,
            self.count() * ROW_H + PAD * 2 + ABOVE + BELOW,
        )
    }

    fn row(&self, size: (i32, i32), at: i32) -> ShellRect {
        ShellRect {
            x: SIDE + PAD,
            y: ABOVE + PAD + at * ROW_H,
            w: size.0 - (SIDE + PAD) * 2,
            h: ROW_H,
        }
    }

    /// The entry at (`x`, `y`) of the image: `Some(None)` on the menu
    /// between its entries, `None` off it.
    pub fn hit(&self, th: &ShellThemeV1, x: i32, y: i32) -> Option<Option<u8>> {
        let size = self.size_in_units(th);
        let (x, y) = (to_units(x), to_units(y));
        if !sheet(size).contains(x, y) {
            return None;
        }
        Some(
            (0..self.count())
                .find(|at| self.row(size, *at).contains(x, y))
                .map(|at| at as u8),
        )
    }

    /// Where the image goes to stand in the middle of `w` x `h`.
    pub fn centered(&self, th: &ShellThemeV1, (w, h): (i32, i32)) -> (i32, i32) {
        let size = self.size(th);
        ((w - size.0) / 2, (h - size.1) / 2)
    }

    /// Where the image goes for a press at `at`: the menu's corner at the
    /// pointer, on the side of it that has room inside `w` x `h`.
    pub fn place(&self, th: &ShellThemeV1, at: (i32, i32), (w, h): (i32, i32)) -> (i32, i32) {
        // The press and the room come in device pixels, and so does the
        // place: the menu's own measures are that many units.
        let size = self.size_in_units(th);
        let sheet = sheet(size);
        let along = |at: i32, lead: i32, len: i32, room: i32| {
            let (lead, len) = (to_px(lead), to_px(len));
            let start = if at + len <= room { at } else { at - len };
            start.clamp(0, (room - len).max(0)) - lead
        };
        (
            along(at.0, SIDE, sheet.w, w),
            along(at.1, ABOVE, sheet.h, h),
        )
    }

    /// The menu as the compositor shows it.
    pub fn image(&self, th: ShellThemeV1, accent: Rgb) -> ShellCarryImageV1 {
        let size = self.size_in_units(&th);
        carry::image(size.0, size.1, th, 255, |surface| {
            widgets::sheet(surface, sheet(size));
            for (at, item) in self.items().enumerate() {
                let r = self.row(size, at as i32);
                let chosen = self.chosen == Some(at as u8) && item.enabled;
                if item.enabled {
                    let color = chosen.then_some(accent);
                    widgets::list_row(surface, r, item.label, None, color, Touch::Rest);
                } else {
                    let _ = paint::text(
                        surface,
                        r.x + 12,
                        th.text_top(r.y + r.h / 2, 13),
                        th.text(13, th.ink_dim),
                        item.label,
                        r.w - INSET * 2 - key_room(&th, item.key),
                    );
                }
                if let Some(key) = item.key {
                    let _ = widgets::key_cap(surface, r.right() - INSET, r.y + r.h / 2, key);
                }
            }
        })
    }
}

/// What an entry needs beside its words for its key: the gap and the cap.
/// The cap stands as far from the right end as words without one do.
fn key_room(th: &ShellThemeV1, key: Option<&str>) -> i32 {
    key.map_or(0, |key| KEY_GAP + widgets::key_cap_width_in(th, key))
}

/// The menu within its image.
fn sheet(size: (i32, i32)) -> ShellRect {
    ShellRect {
        x: SIDE,
        y: ABOVE,
        w: size.0 - SIDE * 2,
        h: size.1 - ABOVE - BELOW,
    }
}

/// The menu of what was pressed.
pub fn shell_menu(target: ShellMenuTargetV1, about: ShellMenuAboutV1) -> ShellMenuV1 {
    use ShellActionV1 as A;
    use ShellMenuDoV1 as Do;
    let mut items = [None; SHELL_MENU_ITEMS];
    let mut n = 0;
    let mut add = |label: &'static str, does: Do, enabled: bool, key: Option<&'static str>| {
        if n < items.len() {
            items[n] = Some(ShellMenuItemV1 {
                label,
                does,
                enabled,
                key,
            });
            n += 1;
        }
    };
    // Only keys that do the same where the menu was opened: F6 and Alt+F4
    // act on the window that has the keyboard.
    let focused = |key: &'static str| about.focused.then_some(key);
    if let ShellMenuTargetV1::Terminal(_) = target {
        add("写す", Do::Copy, about.selected, Some("Ctrl+C"));
        add("貼り付ける", Do::Paste, about.clipboard, Some("Ctrl+V"));
    }
    match target {
        ShellMenuTargetV1::Tab(Some(id)) | ShellMenuTargetV1::Terminal(Some(id)) => {
            if matches!(target, ShellMenuTargetV1::Tab(_)) {
                add("表示する", Do::Show(id), true, None);
            }
            add(
                if about.tiled {
                    "浮かせる"
                } else {
                    "タイルにする"
                },
                Do::Act(A::Tile(id, !about.tiled)),
                true,
                None,
            );
            add(
                "右に分ける",
                Do::Act(A::Split(id, ShellSplitSideV1::Right)),
                true,
                None,
            );
            add(
                "下に分ける",
                Do::Act(A::Split(id, ShellSplitSideV1::Bottom)),
                true,
                None,
            );
            add(
                "移動・大きさの変更",
                Do::Act(A::Arrange(id)),
                !about.minimized,
                focused("F6"),
            );
            add("最小化", Do::Act(A::Minimize(id)), !about.minimized, None);
            add(
                "閉じる",
                Do::Act(A::CloseWindow(id)),
                true,
                focused("Alt+F4"),
            );
        }
        ShellMenuTargetV1::Tab(None) | ShellMenuTargetV1::Terminal(None) => {
            add("新しい端末", Do::Act(A::NewWindow), true, None);
            if about.paned {
                add("作業領域を一枚に", Do::Act(A::Unsplit), true, None);
            }
        }
        ShellMenuTargetV1::Panel(kind) => {
            add("パネルを隠す", Do::Act(A::Panel(kind, false)), true, None);
            add(
                if about.editing {
                    "パネルの編集を終える"
                } else {
                    "パネルを編集する"
                },
                Do::Act(A::Edit(!about.editing)),
                true,
                None,
            );
        }
    }
    ShellMenuV1 {
        items,
        chosen: None,
    }
}

/// The windows Alt+Tab goes through, for a moment in the middle of the
/// screen: the first terminal (`None`), then the others in the order of
/// their tabs, with `chosen` marked. Nothing in it is pressed.
pub fn shell_switcher(
    windows: impl Iterator<Item = (Option<u16>, &'static str)>,
    chosen: Option<u16>,
) -> ShellMenuV1 {
    let mut menu = ShellMenuV1 {
        items: [None; SHELL_MENU_ITEMS],
        chosen: None,
    };
    for (at, (slot, (id, label))) in menu.items.iter_mut().zip(windows).enumerate() {
        *slot = Some(ShellMenuItemV1 {
            label,
            does: id.map_or(
                ShellMenuDoV1::Act(ShellActionV1::View(ShellViewV1::Terminal)),
                ShellMenuDoV1::Show,
            ),
            enabled: true,
            key: None,
        });
        if id == chosen {
            menu.chosen = Some(at as u8);
        }
    }
    menu
}
