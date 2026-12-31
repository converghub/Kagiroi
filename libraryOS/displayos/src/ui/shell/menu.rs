//! The menu a press of the right button opens: what can be done with the
//! tab, the terminal, the window or the panel that was pressed.
//!
//! Everything here is a pure function. Which entries a menu has follows from
//! what was pressed and what is known of it; what an entry does is one of
//! the palette's actions, or a key the terminal knows. The compositor places
//! the menu's image over the windows as it does a carried tab's
//! (`carry.rs`), so a menu is never under the window it belongs to.

use super::app_dock::{SHELL_DOCK_SIZES, ShellDockKeyV1};
use super::carry::{self, ShellCarryImageV1};
use super::config::ShellPanelKindV1;
use super::dock_set::{ShellDockSetV1, ShellDockShowV1};
use super::glass::Look;
use super::home::ShellDockPlaceV1;
use super::layout::ShellRect;
use super::paint::{self, Rgb};
use super::palette::ShellActionV1;
use super::panes::ShellSplitSideV1;
use super::pointer::{ShellHitV1, ShellUiV1, ShellViewV1};
use super::scale::{to_px, to_units};
use super::theme::ShellThemeV1;

/// Most entries a menu has.
pub const SHELL_MENU_ITEMS: usize = 16;
const ROW_H: i32 = 31;
/// What a line between two groups of entries takes.
const RULE_H: i32 = 11;
const PAD: i32 = 6;
const RADIUS: i32 = 14;
const MIN_W: i32 = 184;
const MAX_W: i32 = 320;
/// Before the words, in a menu that marks some of its entries.
const MARK_W: i32 = 20;
/// Between an entry's words and the key that does the same.
const KEY_GAP: i32 = 16;
/// From a row's ends to its words, and to its key.
const INSET: i32 = 12;
/// What the image has around the menu: its shadow.
const SIDE: i32 = 24;
const ABOVE: i32 = 14;
const BELOW: i32 = 36;

/// What the right button went down on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMenuTargetV1 {
    /// A tab, a card of the windows view or a title bar: the terminal's
    /// (`None`) or a window's.
    Tab(Option<u16>),
    /// The text of a terminal: the first one's (`None`) or one in a window.
    Terminal(Option<u16>),
    Panel(ShellPanelKindV1),
    /// The sea of a desk's home.
    Sea,
}

/// What a press of the right button on the desktop itself is on, by the part
/// of the shell there; `None` where there is no menu. `on_terminal` says that
/// the text of the first terminal is there.
pub fn shell_menu_target(
    hit: ShellHitV1,
    ui: &ShellUiV1,
    on_terminal: bool,
) -> Option<ShellMenuTargetV1> {
    use ShellHitV1 as Hit;
    let home = ui.desk && ui.view == ShellViewV1::Home;
    match hit {
        Hit::Tab(tab) | Hit::WindowCard(tab) => Some(ShellMenuTargetV1::Tab(tab)),
        Hit::TabClose(id) => Some(ShellMenuTargetV1::Tab(Some(id))),
        Hit::Header(kind) | Hit::Card(kind) | Hit::Hide(kind) => {
            Some(ShellMenuTargetV1::Panel(kind))
        }
        Hit::None if on_terminal => Some(ShellMenuTargetV1::Terminal(None)),
        // The home answers for all of its ground (`views::hit`).
        Hit::None | Hit::Sheet if home => Some(ShellMenuTargetV1::Sea),
        _ => None,
    }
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
    /// How the dock is set.
    pub dock: ShellDockSetV1,
}

/// What an entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMenuDoV1 {
    Copy,
    Paste,
    /// Bring the window to the front with the keyboard.
    Show(u16),
    Act(ShellActionV1),
    Dock(ShellDockPickV1),
}

/// What an entry of the dock's menus does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellDockPickV1 {
    /// As a press on the sign does.
    Open(ShellDockKeyV1),
    /// One more window of a program that has some.
    More(ShellDockKeyV1),
    /// Keep the sign on the dock, or take it off.
    Keep(ShellDockKeyV1, bool),
    /// Put all windows of the program away, or bring them all back.
    Away(ShellDockKeyV1, bool),
    /// Close all windows of the program.
    Quit(ShellDockKeyV1),
    /// Set the dock.
    Set(ShellDockSetV1),
    /// Open the settings at the dock's.
    Settings,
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
    /// What is in effect now has a mark before its words.
    pub mark: bool,
    /// It ends something.
    pub grave: bool,
    /// A line parts it from the entries above it.
    pub rule: bool,
    /// Said behind its words.
    pub note: Option<&'static str>,
}

impl ShellMenuItemV1 {
    pub const fn new(label: &'static str, does: ShellMenuDoV1) -> Self {
        Self {
            label,
            does,
            enabled: true,
            key: None,
            mark: false,
            grave: false,
            rule: false,
            note: None,
        }
    }

    const fn marked(mut self, on: bool) -> Self {
        self.mark = on;
        self
    }

    const fn after_rule(mut self) -> Self {
        self.rule = true;
        self
    }

    const fn when(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    const fn grave(mut self) -> Self {
        self.grave = true;
        self
    }

    const fn noted(mut self, note: Option<&'static str>) -> Self {
        self.note = note;
        self
    }
}

/// An open menu: its entries, and the one the pointer or the keyboard is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMenuV1 {
    items: [Option<ShellMenuItemV1>; SHELL_MENU_ITEMS],
    pub chosen: Option<u8>,
}

impl ShellMenuV1 {
    /// The first [`SHELL_MENU_ITEMS`] of `items`.
    pub fn of(items: &[ShellMenuItemV1]) -> Self {
        let mut menu = Self {
            items: [None; SHELL_MENU_ITEMS],
            chosen: None,
        };
        for (slot, item) in menu.items.iter_mut().zip(items) {
            *slot = Some(*item);
        }
        menu
    }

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

    /// Whether it keeps a place for marks before the words.
    fn marks(&self) -> i32 {
        if self.items().any(|item| item.mark) {
            MARK_W
        } else {
            0
        }
    }

    /// The menu's size in the shell's own units. An entry with a key has
    /// room for the key beside its words.
    fn size_in_units(&self, th: &ShellThemeV1) -> (i32, i32) {
        let style = th.text(13, [0; 3]);
        let widest = self
            .items()
            .map(|item| paint::measure(item.label, style) + tail_room(th, &item))
            .max()
            .unwrap_or(0);
        let rules = self.items().skip(1).filter(|item| item.rule).count() as i32;
        (
            (widest + self.marks() + PAD * 2 + INSET * 2).clamp(MIN_W, MAX_W) + SIDE * 2,
            self.count() * ROW_H + rules * RULE_H + PAD * 2 + ABOVE + BELOW,
        )
    }

    fn row(&self, size: (i32, i32), at: i32) -> ShellRect {
        let through = self.items().take(at as usize + 1).skip(1);
        let rules = through.filter(|item| item.rule).count() as i32;
        ShellRect {
            x: SIDE + PAD,
            y: ABOVE + PAD + at * ROW_H + rules * RULE_H,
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

    /// Where the image goes to stand by a sign of a dock at `place`, whose
    /// foot, or near side, is at `spot` of a screen of `w` x `h`.
    pub fn place_by(
        &self,
        th: &ShellThemeV1,
        spot: (i32, i32),
        place: ShellDockPlaceV1,
        (w, h): (i32, i32),
    ) -> (i32, i32) {
        let sheet = sheet(self.size_in_units(th));
        let (sw, sh, away) = (to_px(sheet.w), to_px(sheet.h), to_px(10));
        let (x, y) = match place {
            ShellDockPlaceV1::Bottom => (spot.0 - sw / 2, spot.1 - away - sh),
            ShellDockPlaceV1::Left => (spot.0 + away, spot.1 - sh / 2),
            ShellDockPlaceV1::Right => (spot.0 - away - sw, spot.1 - sh / 2),
        };
        let edge = to_px(8);
        (
            x.clamp(edge, (w - sw - edge).max(edge)) - to_px(SIDE),
            y.clamp(edge, (h - sh - edge).max(edge)) - to_px(ABOVE),
        )
    }

    /// The menu as the compositor shows it.
    pub fn image(&self, th: ShellThemeV1, accent: Rgb) -> ShellCarryImageV1 {
        let size = self.size_in_units(&th);
        let look = Look::of(&th);
        let whole = sheet(size);
        let image = carry::image(size.0, size.1, th, 255, |surface| {
            paint::fill_round_rect(surface, whole, RADIUS, look.ground, 255);
            paint::stroke_round_rect(surface, whole, RADIUS, look.edge, look.edge_alpha);
            for (at, item) in self.items().enumerate() {
                let r = self.row(size, at as i32);
                if item.rule && at > 0 {
                    let line = ShellRect {
                        x: r.x + 4,
                        y: r.y - RULE_H / 2 - 1,
                        w: r.w - 8,
                        h: 1,
                    };
                    paint::blend_rect(surface, line, look.edge, look.edge_alpha);
                }
                if self.chosen == Some(at as u8) && item.enabled {
                    let (wash, alpha) = if item.grave {
                        (look.grave, 34)
                    } else {
                        (look.edge, look.wash)
                    };
                    paint::fill_round_rect(surface, r, 9, wash, alpha);
                }
                let ink = match (item.enabled, item.grave) {
                    (false, _) => th.ink_dim,
                    (true, true) => look.grave,
                    (true, false) => th.ink,
                };
                let middle = r.y + r.h / 2;
                if item.mark {
                    let (x, y) = ((r.x + INSET) as f32, middle as f32);
                    for (from, to) in [((0.5, 0.3), (3.7, 3.6)), ((3.7, 3.6), (10.0, -4.0))] {
                        paint::line(
                            surface,
                            (x + from.0, y + from.1),
                            (x + to.0, y + to.1),
                            1.7,
                            accent,
                            255,
                        );
                    }
                }
                let marks = self.marks();
                let w = paint::text(
                    surface,
                    r.x + INSET + marks,
                    th.text_top(middle, 13),
                    th.text(13, ink),
                    item.label,
                    r.w - INSET * 2 - marks - tail_room(&th, &item),
                );
                if let Some(note) = item.note {
                    let x = r.x + INSET + marks + w + NOTE_GAP;
                    let _ = paint::text(
                        surface,
                        x,
                        th.text_top(middle, 11),
                        th.text(11, th.ink_faint),
                        note,
                        r.right() - INSET - x,
                    );
                }
                if let Some(key) = item.key {
                    let _ = paint::text_right(
                        surface,
                        r.right() - INSET,
                        th.text_top(middle, 11),
                        th.text(11, th.ink_faint),
                        key,
                        120,
                    );
                }
            }
        });
        carry::with_shadow(image, whole, RADIUS, look.shadow)
    }
}

/// Between an entry's words and what is said behind them.
const NOTE_GAP: i32 = 10;

/// What an entry needs beside its words: its key, and what is said there.
fn tail_room(th: &ShellThemeV1, item: &ShellMenuItemV1) -> i32 {
    let small = th.text(11, [0; 3]);
    let of =
        |text: Option<&str>, gap: i32| text.map_or(0, |text| gap + paint::measure(text, small));
    of(item.key, KEY_GAP) + of(item.note, NOTE_GAP)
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
    if target == ShellMenuTargetV1::Sea {
        return sea_menu(about);
    }
    let mut items = heapless::Vec::<ShellMenuItemV1, SHELL_MENU_ITEMS>::new();
    let mut add = |label: &'static str, does: Do, enabled: bool, key: Option<&'static str>| {
        let grave = matches!(does, Do::Act(A::CloseWindow(_)));
        let _ = items.push(ShellMenuItemV1 {
            enabled,
            key,
            grave,
            rule: grave,
            ..ShellMenuItemV1::new(label, does)
        });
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
        ShellMenuTargetV1::Sea => {}
    }
    ShellMenuV1::of(&items)
}

/// How the dock is shown, one entry for each way.
fn dock_shows(set: ShellDockSetV1) -> impl Iterator<Item = ShellMenuItemV1> {
    ShellDockShowV1::ALL.into_iter().map(move |show| {
        let label = match show {
            ShellDockShowV1::Always => "ドックをいつも出す",
            ShellDockShowV1::Edge => "マウスを端に寄せたら出す",
            ShellDockShowV1::Never => "ドックを出さない",
        };
        let next = ShellDockSetV1 { show, ..set };
        let does = ShellMenuDoV1::Dock(ShellDockPickV1::Set(next));
        ShellMenuItemV1::new(label, does).marked(set.show == show)
    })
}

/// What can be done at home, away from everything on it.
fn sea_menu(about: ShellMenuAboutV1) -> ShellMenuV1 {
    use ShellActionV1 as A;
    let act = |label, action| ShellMenuItemV1::new(label, ShellMenuDoV1::Act(action));
    let mut items = heapless::Vec::<ShellMenuItemV1, SHELL_MENU_ITEMS>::new();
    let _ = items.extend_from_slice(&[
        act("棚を見る", A::Shelf),
        act("新しい端末", A::NewWindow),
        act("画面を写真に撮る", A::Picture(false)),
    ]);
    for (at, item) in dock_shows(about.dock).enumerate() {
        let _ = items.push(if at == 0 { item.after_rule() } else { item });
    }
    let settings = act("設定", A::View(ShellViewV1::Settings));
    let _ = items.push(settings.after_rule());
    ShellMenuV1::of(&items)
}

/// A window of a program, as the menu of its sign lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDockWindowV1 {
    pub id: u16,
    pub title: &'static str,
    pub front: bool,
    /// It was put away.
    pub away: bool,
}

/// Windows the menu of a sign lists.
const DOCK_WINDOWS: usize = 6;

/// The menu of a sign: its windows, and what can be done with them and it.
pub fn shell_dock_menu(
    key: ShellDockKeyV1,
    windows: &[ShellDockWindowV1],
    kept: bool,
) -> ShellMenuV1 {
    use ShellDockPickV1 as Pick;
    let pick = |label, pick| ShellMenuItemV1::new(label, ShellMenuDoV1::Dock(pick));
    let mut items = heapless::Vec::<ShellMenuItemV1, SHELL_MENU_ITEMS>::new();
    if let ShellDockKeyV1::Small(id) = key {
        let _ = items.push(pick("元に戻す", Pick::Open(key)));
        let close = ShellMenuDoV1::Act(ShellActionV1::CloseWindow(id));
        let close = ShellMenuItemV1::new("閉じる", close);
        let _ = items.push(close.grave().after_rule());
        return ShellMenuV1::of(&items);
    }
    for window in windows.iter().take(DOCK_WINDOWS) {
        let show = ShellMenuItemV1::new(window.title, ShellMenuDoV1::Show(window.id));
        let note = window.away.then_some("しまってあります");
        let _ = items.push(show.marked(window.front).noted(note));
    }
    let of_program = matches!(key, ShellDockKeyV1::Program(_));
    if windows.is_empty() {
        let _ = items.push(pick("開く", Pick::Open(key)));
    }
    if of_program && !windows.is_empty() || key == ShellDockKeyV1::Terminal {
        let more = pick("新しい窓", Pick::More(key));
        let _ = items.push(if windows.is_empty() {
            more
        } else {
            more.after_rule()
        });
    }
    if key.is_kept() {
        let keep = pick("ドックに残す", Pick::Keep(key, !kept)).marked(kept);
        let _ = items.push(keep.after_rule());
    }
    if !windows.is_empty() {
        let away = windows.iter().all(|window| window.away);
        let label = if away {
            "すべて出す"
        } else {
            "すべてしまう"
        };
        let _ = items.push(pick(label, Pick::Away(key, !away)).after_rule());
        let _ = items.push(pick("終了", Pick::Quit(key)).grave());
    }
    ShellMenuV1::of(&items)
}

/// The menu of the dock itself.
pub fn shell_dock_own_menu(set: ShellDockSetV1) -> ShellMenuV1 {
    let to =
        |label, next| ShellMenuItemV1::new(label, ShellMenuDoV1::Dock(ShellDockPickV1::Set(next)));
    let mut items = heapless::Vec::<ShellMenuItemV1, SHELL_MENU_ITEMS>::new();
    for item in dock_shows(set) {
        let _ = items.push(item);
    }
    let grows = set.grow > 100;
    let grow = if grows {
        100
    } else {
        super::dock_set::SHELL_DOCK_GROW
    };
    let size = |by: i32| {
        let (least, most) = (*SHELL_DOCK_SIZES.start(), *SHELL_DOCK_SIZES.end());
        let size = (i32::from(set.size) + by).clamp(i32::from(least), i32::from(most));
        ShellDockSetV1 {
            size: size as u8,
            ..set
        }
    };
    let _ = items.extend_from_slice(&[
        to("近づくと大きくする", ShellDockSetV1 { grow, ..set })
            .marked(grows)
            .after_rule(),
        to(
            "印に台を付ける",
            ShellDockSetV1 {
                blocks: !set.blocks,
                ..set
            },
        )
        .marked(set.blocks),
        to("印を大きくする", size(8))
            .after_rule()
            .when(size(8) != set),
        to("印を小さくする", size(-8)).when(size(-8) != set),
    ]);
    for (at, (label, place)) in [
        ("左に置く", ShellDockPlaceV1::Left),
        ("下に置く", ShellDockPlaceV1::Bottom),
        ("右に置く", ShellDockPlaceV1::Right),
    ]
    .into_iter()
    .enumerate()
    {
        let item = to(label, ShellDockSetV1 { place, ..set }).marked(set.place == place);
        let _ = items.push(if at == 0 { item.after_rule() } else { item });
    }
    let settings = ShellMenuDoV1::Dock(ShellDockPickV1::Settings);
    let _ = items.push(ShellMenuItemV1::new("ドックの設定", settings).after_rule());
    ShellMenuV1::of(&items)
}
