//! The command palette: a sheet over the work area that lists what can be
//! changed about the shell, narrows the list as the user types and runs the
//! entry they pick.
//!
//! Everything here is a pure function. What the palette lists follows from
//! the composition and from the windows that were open when it opened (to
//! go to, to make a tile of the work area or to let float again); a
//! query that starts with `>` is a command line for the terminal instead.
//! What the palette shows is part of the pointer state
//! (`ShellUiV1::palette`) and so of the snapshot; and running an entry gives
//! back the composition and state after it (`ShellOutcomeV1`). Reading and
//! writing the saved composition is left to the caller (`ShellIoV1`), and so
//! is running a command line (`ShellOutcomeV1::run`): the palette starts
//! nothing itself.
//!
//! The same sheet also shows the messages since the boot
//! (`ShellSheetV1::Messages`, `history.rs`): what is typed narrows them, and
//! the arrows go through them. It opens, holds the terminal and closes like
//! the list of commands, because it is the same sheet. So does the list of
//! keys (`ShellSheetV1::Keys`, `keys.rs`), which is only read and closed.

extern crate alloc;

#[path = "palette/search.rs"]
pub(super) mod search;

use alloc::vec::Vec;
use core::fmt::Write as _;

use super::apps::{ShellCommandV1, ShellOfferV1};
use super::config::{ShellConfigV1, ShellLightV1, ShellPanelKindV1, ShellSideV1};
use super::format::{self, ShellText};
use super::history;
use super::input_line::ShellInputTextV1;
use super::keys;
use super::layout::{ShellLayoutV1, ShellRect};
use super::mac::{self, ShellMacV1};
use super::notices::{self, ShellNoticeKindV1, ShellNoticeV1};
use super::paint::{self, Surface};
use super::panes::{ShellPaneV1, ShellPanesV1, ShellSplitSideV1};
use super::pointer::{ShellHitV1, ShellToolV1, ShellUiV1, ShellViewV1};
use super::snapshot::{SHELL_MAX_WINDOWS, ShellSnapshotV1, ShellWindowV1};
use super::start::{self, ShellOpenV1};
use super::theme::{
    ShellFontV1, ShellThemePresetV1, ShellThemeTokenV1, ShellThemeV1, ShellThemeValueV1,
};
use super::widgets::{self, Icon};

/// Entries the sheet shows at once.
pub const SHELL_PALETTE_ROWS: usize = 8;
/// Messages the sheet shows at once.
pub const SHELL_MESSAGE_ROWS: usize = 14;
/// Bytes of a query: 96 letters, or 32 kana.
const QUERY_CAP: usize = 96;
/// What a query starts with when it is a command line for the terminal.
const COMMAND_SIGN: char = '>';

/// How large the sheet and its parts are.
struct Sizes {
    w: i32,
    messages_w: i32,
    /// How far below the top of the work area it lies.
    top: i32,
    field: i32,
    row: i32,
    message: i32,
    foot: i32,
    /// Above and below the entries, and beside them.
    pad: i32,
    side: i32,
}

/// Over the work area of the bench.
const BENCH: Sizes = Sizes {
    w: 560,
    messages_w: 680,
    top: 28,
    field: 46,
    row: 30,
    message: 26,
    foot: 30,
    pad: 6,
    side: 6,
};
/// Over the windows of a desk, where it is the way to everything.
const DESK: Sizes = Sizes {
    w: 640,
    messages_w: 700,
    top: 62,
    field: 60,
    row: 46,
    message: 36,
    foot: 38,
    pad: 8,
    side: 8,
};

/// Whether the sheet lies over the windows as an image of its own
/// (`search`). A page has no compositor to put it there.
pub(super) fn floats(layout: &ShellLayoutV1) -> bool {
    layout.desk.is_some() && cfg!(not(target_arch = "wasm32"))
}

fn sizes(layout: &ShellLayoutV1) -> &'static Sizes {
    if floats(layout) { &DESK } else { &BENCH }
}
/// The last thing the copy can start with: three permits, then the notes.
const MAC_LAST: i32 = libos_common::host_view::HOST_VIEW_MAX_ROWS as i32;

/// Something the palette can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellActionV1 {
    Theme(ShellThemePresetV1),
    Light(ShellLightV1),
    Font(ShellFontV1),
    /// Text larger or smaller by this many percent; zero is the normal size.
    TextSize(i8),
    Side(ShellSideV1),
    Panel(ShellPanelKindV1, bool),
    /// End the trial of a custom panel: keep it (true), or drop it.
    Trial(bool),
    /// Say what a program is to make better about the panel it has on trial.
    Fix,
    /// Send it what was typed.
    SendFix,
    Edit(bool),
    Motion(bool),
    Tool(ShellToolV1, bool),
    View(ShellViewV1),
    Rail(bool),
    Save,
    Load,
    Reset,
    /// Open another terminal, in a window of its own.
    NewWindow,
    /// Start the launch entry in this slot of the composition.
    Launch(u8),
    /// Run what was typed behind `>` as a command line.
    RunTyped,
    /// Look for what was typed among the person's files.
    FindFiles,
    /// Bring the window with this id to the front and give it the keyboard.
    Window(u16),
    /// Make the window with this id a tile of the work area, or let it
    /// float again.
    Tile(u16, bool),
    /// Split the work area: the window with this id becomes a tile of a
    /// new pane on that side of the terminal's, or of the first pane when
    /// the terminal has none.
    Split(u16, ShellSplitSideV1),
    /// End the split: one work area again.
    Unsplit,
    /// Take the last change of the composition back, or do it again.
    Undo,
    Redo,
    /// Show the programs that can be put in.
    Shelf,
    /// Show what is open, as pictures of the windows.
    Overview,
    /// Go through the first guide again.
    Welcome,
    /// Take a picture of the screen (true: of the window with the keyboard).
    Picture(bool),
    /// Show the messages since the boot.
    Messages,
    /// List what was changed about the composition.
    Changes,
    /// Move the desktop's clock to this many minutes from UTC.
    Clock(i16),
    /// Open what a row of the Start panel names.
    Open(ShellOpenV1),
    /// Move and size the window with this id from the keyboard.
    Arrange(u16),
    /// Put the window with this id behind its tab.
    Minimize(u16),
    /// Close the window with this id.
    CloseWindow(u16),
    /// Open the Memo window.
    Memo,
    /// Open the Memo window with the document that has this id.
    Note(u16),
    /// Open the window of the files.
    Files,
    /// End the machine, or start it again, after the saves are on the disk.
    ShutDown,
    Restart,
    CancelPower,
    ConfirmPower,
    /// Start the program in this place of the list the system has.
    Program(u8),
    /// Show the copy of what the Mac recorded about external AIs.
    Mac,
    /// Show the keys that can be pressed.
    Keys,
}

/// What an outcome opens in the Memo window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMemoV1 {
    /// The document used last.
    Last,
    Note(u16),
}

/// Documents the palette offers.
const PALETTE_NOTES: usize = 12;

/// The documents a desktop can open. A desktop that keeps none (the
/// browser's) gives the palette no list, and then nothing about them is
/// offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Notes {
    kept: bool,
    count: u8,
    ids: [u16; PALETTE_NOTES],
    titles: [ShellText; PALETTE_NOTES],
}

impl Notes {
    const NONE: Self = Self {
        kept: false,
        count: 0,
        ids: [0; PALETTE_NOTES],
        titles: [ShellText::EMPTY; PALETTE_NOTES],
    };

    fn iter(&self) -> impl Iterator<Item = (u16, &str)> {
        self.ids
            .iter()
            .zip(&self.titles)
            .take(usize::from(self.count))
            .map(|(id, title)| (*id, title.as_str()))
    }
}

/// What the palette offers beside the composition and the windows: handed
/// in once, as it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lists {
    /// What Undo would take back and Redo do again; empty when there is
    /// nothing to.
    undo: ShellText,
    redo: ShellText,
    /// What was open before the restart and is not again: its names.
    again: ShellText,
    notes: Notes,
}

impl Lists {
    const NONE: Self = Self {
        undo: ShellText::EMPTY,
        redo: ShellText::EMPTY,
        again: ShellText::EMPTY,
        notes: Notes::NONE,
    };
}

/// Only a fixed program name goes to the package launcher. Files receives
/// the search text as one literal argument, including quotes and spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellFileSearchV1(ShellInputTextV1<QUERY_CAP>);

impl ShellFileSearchV1 {
    pub const PROGRAM: &str = "pkg run files";

    pub fn args(&self) -> [&str; 2] {
        ["--find", self.0.as_str()]
    }
}

/// What the caller has to do after an action that the shell can not do by
/// itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellIoV1 {
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    Reader(super::reader_model::Press),
    /// Write the outcome's composition.
    Save,
    /// Read the saved composition and put it into effect.
    Load,
    /// Take the last change of the composition back, or do it again
    /// (`step_shell_config`).
    Undo,
    Redo,
    /// Open the program at this place of `ShellStartV1`.
    Program(u8),
    /// Open Files with the search field already filled.
    FindFiles(ShellFileSearchV1),
    /// Open what was open before the restart.
    Again,
    /// What was pressed in the updates view.
    Update(super::updates::ShellUpdatesPressV1),
    /// Take a picture of the screen, or of the window with the keyboard.
    Picture(bool),
    /// Show what is open, or put that away again.
    Overview,
    /// Open the first guide.
    Welcome,
    /// Open the window of the files.
    Files,
    /// Tell the program whose panel is on trial what to make better.
    Fix(ShellInputTextV1<QUERY_CAP>),
    ShutDown,
    Restart,
}

/// The composition and the pointer state after something was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellOutcomeV1 {
    pub cfg: ShellConfigV1,
    pub ui: ShellUiV1,
    pub io: Option<ShellIoV1>,
    /// What gets the keyboard afterwards, when that changes.
    pub focus: Option<ShellFocusV1>,
    /// A command line to give to the terminal as if it had been typed.
    pub run: Option<ShellCommandV1>,
    /// A window to make a tile of the work area (true) or to let float.
    pub tile: Option<(u16, bool)>,
    /// Open another terminal, in a window of its own, and give it the
    /// keyboard.
    pub open: bool,
    /// A window to close.
    pub close: Option<u16>,
    /// A window to put behind its tab.
    pub minimize: Option<u16>,
    /// A window to move and size from the keyboard.
    pub arrange: Option<u16>,
    /// A window's tab to move to where another one stands (`None`: to the
    /// end of the row).
    pub reorder: Option<(u16, Option<u16>)>,
    /// What to open in the Memo window.
    pub memo: Option<ShellMemoV1>,
    /// Put every window away: the home is seen whole.
    pub clear: bool,
}

impl ShellOutcomeV1 {
    /// Nothing done beyond the given composition and state.
    pub const fn of(cfg: ShellConfigV1, ui: ShellUiV1) -> Self {
        Self {
            cfg,
            ui,
            io: None,
            focus: None,
            run: None,
            tile: None,
            open: false,
            close: None,
            minimize: None,
            arrange: None,
            reorder: None,
            memo: None,
            clear: false,
        }
    }
}

/// What an outcome gives the keyboard to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFocusV1 {
    /// The shell itself, and with it the terminal.
    Terminal,
    /// A window, by its id.
    WindowId(u16),
}

/// What the sheet over the work area shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellSheetV1 {
    /// The commands of the palette.
    #[default]
    Commands,
    Power {
        restart: bool,
    },
    /// The messages since the boot.
    Messages,
    /// The copy of what the Mac recorded about external AIs.
    Mac,
    /// The keys that can be pressed.
    Keys,
    /// What a program is to make better about the panel it has on trial.
    Fix,
}

/// One entry the sheet shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPaletteRowV1 {
    pub action: ShellActionV1,
    title: ShellText,
}

impl ShellPaletteRowV1 {
    pub fn title(&self) -> &str {
        self.title.as_str()
    }
}

/// The open palette: what was typed, what that leaves and what is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPaletteV1 {
    query: [u8; QUERY_CAP],
    len: u8,
    /// What is composed behind the query and is not part of it yet.
    preedit: ShellInputTextV1<QUERY_CAP>,
    /// Index into `rows` of the entry Enter runs.
    pub selected: u8,
    /// Entries that match; `rows` holds those from `first` on.
    pub total: u16,
    pub rows: [Option<ShellPaletteRowV1>; SHELL_PALETTE_ROWS],
    /// The windows that were open when the palette opened. The list stays
    /// as it is while the palette is open, so an entry never changes its
    /// meaning under the pointer.
    windows: [ShellWindowV1; SHELL_MAX_WINDOWS],
    window_count: u8,
    /// What is offered beside the composition and the windows.
    lists: Lists,
    sheet: ShellSheetV1,
    /// The messages in view, newest first.
    messages: [ShellNoticeV1; SHELL_MESSAGE_ROWS],
    /// Which of the entries, or of the messages, that match is the first in
    /// view.
    first: u16,
    /// What the system has to start, as it was when the palette opened.
    programs: &'static [ShellOfferV1],
}

/// A key as the palette understands it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPaletteKeyV1 {
    Char(char),
    Backspace,
    Up,
    Down,
    Enter,
    Esc,
}

pub(super) fn capitalized(name: &str) -> ShellText {
    let mut out = ShellText::EMPTY;
    let mut chars = name.chars();
    if let Some(first) = chars.next() {
        let _ = write!(out, "{}{}", first.to_ascii_uppercase(), chars.as_str());
    }
    out
}

/// A title as the English words of an entry have it: a terminal is found by
/// "terminal 2" too.
fn in_english(title: &str) -> ShellText {
    match title.strip_prefix(super::SHELL_TERMINAL_TITLE) {
        Some(number) => format::text(format_args!("Terminal{number}")),
        None => format::plain(title),
    }
}

/// Everything the palette offers for this composition and these windows, in
/// the order it is listed without a query: what can be started, the windows
/// to go to, then what can be changed about the shell. An entry that would
/// change nothing is left out.
fn entries(
    cfg: &ShellConfigV1,
    ui: &ShellUiV1,
    windows: &[ShellWindowV1],
    lists: &Lists,
    programs: &[ShellOfferV1],
) -> Vec<Entry> {
    use ShellActionV1 as A;
    let edit = ui.edit;
    let mut out = Vec::new();
    // Each entry says what it does in Japanese and is found by those words
    // and by the English ones it had (`key`).
    let mut add = |action: ShellActionV1, title: ShellText, key: ShellText| {
        out.push(Entry { action, title, key })
    };
    let both = |ja: &str, en: &str, what: &str| {
        (
            format::text(format_args!("{ja}: {what}")),
            format::text(format_args!("{en}: {}", in_english(what).as_str())),
        )
    };
    // On a desk what is opened is called by its name alone: its sign and the
    // kind at its end say the rest. It is still found by the words before.
    let named = |ja: &str, en: &str, what: &str| {
        let (title, key) = both(ja, en, what);
        if ui.desk {
            let key = format::text(format_args!("{} {ja}", key.as_str()));
            (format::plain(what), key)
        } else {
            (title, key)
        }
    };
    // A trial waits for its answer.
    if let Some(panel) = cfg.tried() {
        // With the program that asked for it, when one did.
        let by = cfg.trial.and_then(|trial| trial.by());
        let title = match &by {
            Some(by) => format::text(format_args!(
                "{}（{}）",
                panel.title.as_str(),
                by.name.as_str()
            )),
            None => format::plain(panel.title.as_str()),
        };
        let title = title.as_str();
        for (keep, ja, en) in [
            (true, "試しているパネルを残す", "Keep the tried panel"),
            (false, "試しているパネルを捨てる", "Drop the tried panel"),
        ] {
            let (title, key) = both(ja, en, title);
            add(A::Trial(keep), title, key);
        }
        if by.is_some() {
            let (title, key) = both("一言を添えて直してもらう", "Ask to fix", title);
            add(A::Fix, title, key);
        }
    }
    // What was at hand before a restart is what is looked for first after it.
    if !lists.again.as_str().is_empty() {
        let (title, key) = both("続きを開く", "Reopen", lists.again.as_str());
        add(A::Open(ShellOpenV1::Again), title, key);
    }
    for (slot, app) in cfg.apps.iter().enumerate().filter(|(_, a)| a.is_defined()) {
        let (title, key) = named("開く", "Open", app.title.as_str());
        add(A::Launch(slot as u8), title, key);
    }
    // The person's own entries come first; one that starts the same is
    // theirs, not listed twice. A desk has the programs of its store here,
    // and what else the image holds after the places it leads to.
    let of_store = |program: &ShellOfferV1| program.command.as_str().starts_with("pkg run ");
    // The window of the files stands first on a desk, as on its dock, and the
    // store's program of that name is not listed beside it. A page has none.
    let files = cfg!(not(target_arch = "wasm32")).then(|| {
        let key = "Files Finder Explorer ファイル フォルダー";
        (A::Files, format::plain("ファイル"), format::plain(key))
    });
    let offered = |here: fn(bool) -> bool| {
        let own = |line: &ShellCommandV1| {
            cfg.apps.iter().any(|app| app.command == *line)
                || files.is_some() && line.as_str() == ShellFileSearchV1::PROGRAM
        };
        programs
            .iter()
            .enumerate()
            .take(usize::from(u8::MAX))
            .filter(move |(_, program)| !own(&program.command) && here(of_store(program)))
            .map(|(slot, program)| {
                let (title, mut key) = named("開く", "Open", program.title.as_str());
                // It is found by the name of its package too.
                let name = program.command.as_str().rsplit(' ').next();
                let _ = write!(key, " {}", name.unwrap_or_default());
                (A::Program(slot as u8), title, key)
            })
    };
    let first = files.filter(|_| ui.desk).into_iter();
    for (action, title, key) in first.chain(offered(if ui.desk { |store| store } else { |_| true }))
    {
        add(action, title, key);
    }
    for window in windows.iter().filter(|w| !w.focused && !w.title.is_empty()) {
        let (title, key) = named("窓", "Window", window.title);
        add(A::Window(window.id), title, key);
    }
    // How large a window is comes after the places of a desk, which are
    // looked for more often.
    let sized = |window: &ShellWindowV1| match (window.tiled, ui.desk) {
        (true, false) => both("浮かせる", "Float", window.title),
        (false, false) => both("タイルにする", "Tile", window.title),
        (true, true) => both("元の大きさに戻す", "Restore, float", window.title),
        (false, true) => both("いっぱいに広げる", "Maximize, tile", window.title),
    };
    let titled = || windows.iter().filter(|w| !w.title.is_empty());
    for window in titled().filter(|_| !ui.desk) {
        let (title, key) = sized(window);
        add(A::Tile(window.id, !window.tiled), title, key);
    }
    // The browser's desktop has no store of programs.
    let stocked = cfg!(not(target_arch = "wasm32"))
        && !(ui.view == ShellViewV1::Updates && ui.updates.on_shelf());
    // Where a desk leads to, each by one plain name; what else the shell
    // shows is listed with the views below.
    if ui.desk {
        if ui.view != ShellViewV1::Home {
            add(
                A::View(ShellViewV1::Home),
                format::plain("ホーム"),
                format::plain("Home"),
            );
        } else if windows.iter().any(|window| window.visible) {
            add(
                A::View(ShellViewV1::Home),
                format::plain("ホーム: 窓をぜんぶしまう"),
                format::plain("Home: put every window away, show desktop"),
            );
        }
        if stocked {
            add(
                A::Shelf,
                format::plain("棚"),
                format::plain("Shelf: install a program プログラムを選んで入れる"),
            );
        }
        if ui.view != ShellViewV1::Terminal {
            add(
                A::View(ShellViewV1::Terminal),
                format::plain("端末"),
                format::plain("Terminal"),
            );
        }
        if ui.view != ShellViewV1::Settings {
            add(
                A::View(ShellViewV1::Settings),
                format::plain("設定"),
                format::plain("Settings"),
            );
        }
    }
    for (action, ja, en, what) in [
        (A::Undo, "取り消す", "Undo", lists.undo),
        (A::Redo, "やり直す", "Redo", lists.redo),
    ] {
        if !what.as_str().is_empty() {
            let (title, key) = both(ja, en, what.as_str());
            add(action, title, key);
        }
    }
    add(
        A::NewWindow,
        format::plain("新しい端末"),
        format::plain("New terminal"),
    );
    if let Some((action, title, key)) = files.filter(|_| !ui.desk) {
        add(action, title, key);
    }
    if lists.notes.kept {
        add(
            A::Memo,
            format::plain("ノート"),
            format::plain("Notes Memo ノート メモ"),
        );
        for (id, title) in lists.notes.iter() {
            let (ja, en) = both("ノートを開く", "Open note", title);
            add(A::Note(id), ja, en);
        }
    }
    for (action, title, key) in offered(|store| !store).filter(|_| ui.desk) {
        add(action, title, key);
    }
    for window in titled().filter(|_| ui.desk) {
        let (title, key) = sized(window);
        add(A::Tile(window.id, !window.tiled), title, key);
    }
    // A display without a window manager has nothing to move or to put
    // behind a tab.
    let managed = cfg!(not(target_arch = "wasm32"));
    for window in windows.iter().filter(|w| managed && !w.title.is_empty()) {
        let f6 = if window.focused { " (F6)" } else { "" };
        add(
            A::Arrange(window.id),
            format::text(format_args!("移動・大きさの変更: {}{f6}", window.title)),
            format::text(format_args!(
                "Move or resize: {}{f6}",
                in_english(window.title).as_str()
            )),
        );
        if window.visible {
            let (title, key) = both("最小化", "Minimize", window.title);
            add(A::Minimize(window.id), title, key);
        }
    }
    for window in windows.iter().filter(|w| !w.title.is_empty()) {
        let f4 = if window.focused { " (Alt+F4)" } else { "" };
        add(
            A::CloseWindow(window.id),
            format::text(format_args!("閉じる: {}{f4}", window.title)),
            format::text(format_args!(
                "Close: {}{f4}",
                in_english(window.title).as_str()
            )),
        );
    }
    // Beside the terminal: a window on one half of the work area. A desk has
    // no terminal there to split off from.
    for window in windows.iter().filter(|w| !ui.desk && !w.title.is_empty()) {
        for (side, ja, en) in [
            (ShellSplitSideV1::Right, "右に分ける", "Split right"),
            (ShellSplitSideV1::Left, "左に分ける", "Split left"),
            (ShellSplitSideV1::Bottom, "下に分ける", "Split below"),
            (ShellSplitSideV1::Top, "上に分ける", "Split above"),
        ] {
            let (title, key) = both(ja, en, window.title);
            add(A::Split(window.id, side), title, key);
        }
    }
    if ui.panes.is_some() {
        add(
            A::Unsplit,
            format::plain("作業領域を一枚に"),
            format::plain("One work area"),
        );
    }
    for view in ShellViewV1::ALL
        .into_iter()
        .chain([ShellViewV1::Parts, ShellViewV1::City])
    {
        let named = ui.desk
            && matches!(
                view,
                ShellViewV1::Terminal
                    | ShellViewV1::Settings
                    | ShellViewV1::Tile
                    | ShellViewV1::Windows
            );
        if view != ui.view && !named {
            let title = match view {
                // The shelf itself has an entry of its own below.
                ShellViewV1::Updates => format::plain("更新: 届いた版と、戻れるところ"),
                // Pages of one sheet, by what a person looks for in them.
                ShellViewV1::System => format::plain("システム"),
                ShellViewV1::Processes => format::plain("システム: 動いているもの"),
                _ => format::text(format_args!("表示: {}", view_title(view))),
            };
            let key = match view {
                ShellViewV1::System => {
                    format::plain("View: System 表示 メモリ CPU ようす 重い 忙しい")
                }
                ShellViewV1::Processes => {
                    format::plain("View: Processes 表示 プロセス プログラム 重い")
                }
                _ => format::text(format_args!("View: {}", capitalized(view.name()).as_str())),
            };
            add(A::View(view), title, key);
        }
    }

    // A desk has pictures of its windows instead of a page about them.
    if ui.desk {
        add(
            A::Overview,
            format::plain("開いている窓の一覧 (F3)"),
            format::plain("Open windows (F3)"),
        );
        add(
            A::Welcome,
            format::plain("最初の案内をもう一度見る"),
            format::plain("Welcome guide はじめに 使い方 ヘルプ help"),
        );
    }
    // A page takes no picture of itself: the browser does.
    if cfg!(not(target_arch = "wasm32")) {
        add(
            A::Picture(false),
            format::plain("画面を写す（スクリーンショット）"),
            format::plain("Screenshot"),
        );
        if windows.iter().any(|w| w.focused) {
            add(
                A::Picture(true),
                format::plain("この窓だけを写す（スクリーンショット）"),
                format::plain("Screenshot of this window"),
            );
        }
    }
    if stocked && !ui.desk {
        add(
            A::Shelf,
            format::plain("棚: プログラムを選んで入れる"),
            format::plain("Shelf: install a program"),
        );
    }
    add(
        A::Messages,
        format::plain("起動からの知らせ"),
        format::plain("Messages since the start"),
    );
    // The keys it lists are the native desktop's: the browser's has no
    // window manager and a prompt of its own.
    if cfg!(not(target_arch = "wasm32")) {
        add(A::Keys, format::plain("キーの一覧"), format::plain("Keys"));
    }
    if !ui.desk || edit {
        add(
            A::Edit(!edit),
            format::plain(if edit {
                "パネルの編集を終える"
            } else {
                "パネルを編集する"
            }),
            format::plain(if edit {
                "Finish editing panels"
            } else {
                "Edit panels"
            }),
        );
    }
    for preset in ShellThemePresetV1::ALL {
        if preset != cfg.theme.preset {
            add(
                A::Theme(preset),
                format::text(format_args!("見た目: {}", preset.said())),
                format::text(format_args!("Theme: {}", preset.name())),
            );
        }
    }
    for light in ShellLightV1::ALL.into_iter().chain([ShellLightV1::Custom]) {
        if light != cfg.light {
            add(
                A::Light(light),
                format::text(format_args!("光: {}", light.said())),
                format::text(format_args!("Light: {}", light.name())),
            );
        }
    }
    for font in ShellFontV1::ALL {
        if font != cfg.theme.font {
            let (title, key) = both("書体", "Font", capitalized(font.name()).as_str());
            add(A::Font(font), title, key);
        }
    }
    for (step, ja, en, offered) in [
        (5, "大きく", "larger", cfg.theme.font_scale < 120),
        (-5, "小さく", "smaller", cfg.theme.font_scale > 85),
        (
            0,
            "標準の大きさ",
            "normal size",
            cfg.theme.font_scale != 100,
        ),
    ] {
        if offered {
            add(
                A::TextSize(step),
                format::text(format_args!("文字: {ja}")),
                format::text(format_args!("Text: {en}")),
            );
        }
    }
    for (side, ja, en) in [
        (ShellSideV1::Right, "右に置く", "on the right"),
        (ShellSideV1::Left, "左に置く", "on the left"),
        (ShellSideV1::Hidden, "隠す", "hidden"),
    ] {
        if side != cfg.side && !ui.desk {
            add(
                A::Side(side),
                format::text(format_args!("パネル: {ja}")),
                format::text(format_args!("Panels: {en}")),
            );
        }
    }
    for slot in cfg.panels {
        let title = cfg.panel_title(slot.kind);
        if title.is_empty() || ui.desk {
            // A custom slot nothing is defined in, or a desk, which has no
            // column to show it in.
            continue;
        }
        let (ja, en) = if slot.enabled {
            both("パネルを隠す", "Hide panel", title)
        } else {
            both("パネルを出す", "Show panel", title)
        };
        add(A::Panel(slot.kind, !slot.enabled), ja, en);
    }
    add(
        A::Motion(!cfg.motion),
        format::plain(if cfg.motion {
            "動き: 切る"
        } else {
            "動き: 入れる"
        }),
        format::plain(if cfg.motion {
            "Motion: off"
        } else {
            "Motion: on"
        }),
    );
    for tool in ShellToolV1::ALL {
        let shown = cfg.tools.contains(&Some(tool));
        add(
            A::Tool(tool, !shown),
            format::text(format_args!(
                "上のバー: {}のボタンを{}",
                tool.said(),
                if shown { "外す" } else { "足す" }
            )),
            format::text(format_args!(
                "Top bar: {} the {} button",
                if shown { "remove" } else { "add" },
                tool.name()
            )),
        );
    }
    if !ui.desk {
        add(
            A::Rail(!cfg.rail),
            format::plain(if cfg.rail {
                "左の列: 隠す"
            } else {
                "左の列: 出す"
            }),
            format::plain(if cfg.rail { "Rail: hide" } else { "Rail: show" }),
        );
    }
    for (offset, ja, en) in [
        (
            540,
            "時計: 日本時間 (JST, +09:00)",
            "Clock: Japan (JST, +09:00)",
        ),
        (0, "時計: 協定世界時 (UTC)", "Clock: universal time (UTC)"),
    ] {
        if cfg.utc_offset_min != offset {
            add(A::Clock(offset), format::plain(ja), format::plain(en));
        }
    }
    add(
        A::Changes,
        format::plain("デスクトップの変更を一覧する"),
        format::plain("List changes to the desktop"),
    );
    // The browser's desktop was not started by a Mac that could tell it.
    if cfg!(not(target_arch = "wasm32")) {
        add(
            A::Mac,
            format::plain("外部AI（Mac側の写し）"),
            format::plain("External AI (Mac)"),
        );
    }
    add(
        A::Save,
        format::plain("いまの設定をまとめて保存する"),
        format::plain("Save this composition"),
    );
    add(
        A::Load,
        format::plain("保存した設定を読み込む"),
        format::plain("Load the saved composition"),
    );
    if *cfg != ShellConfigV1::DEFAULT {
        add(
            A::Reset,
            format::plain("はじめの設定に戻す"),
            format::plain("Reset to the defaults"),
        );
    }
    // The browser's desktop has no machine of its own to end.
    if cfg!(not(target_arch = "wasm32")) {
        add(
            A::ShutDown,
            format::plain("電源を切る"),
            format::plain("Shut down, shutdown, power off, poweroff"),
        );
        add(
            A::Restart,
            format::plain("再起動"),
            format::plain("Restart"),
        );
    }
    out
}

/// What a view is called.
pub fn shell_view_title(view: ShellViewV1) -> &'static str {
    view_title(view)
}

pub(super) fn view_title(view: ShellViewV1) -> &'static str {
    match view {
        ShellViewV1::Terminal => super::SHELL_TERMINAL_TITLE,
        ShellViewV1::Windows => "窓",
        ShellViewV1::System => "システム",
        ShellViewV1::Tile => "タイル",
        ShellViewV1::Processes => "動いているもの",
        ShellViewV1::Task => "タスク",
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellViewV1::Reader => "自己改善",
        ShellViewV1::Settings => "設定",
        ShellViewV1::Updates => "棚",
        ShellViewV1::Parts => "部品の一覧",
        ShellViewV1::City => "記憶を編む街",
        ShellViewV1::Home => "ホーム",
    }
}

/// One thing the palette offers: what it does, its title, and the English
/// words it is found by too.
struct Entry {
    action: ShellActionV1,
    title: ShellText,
    key: ShellText,
}

/// Everything the palette offers for a composition, with nothing typed:
/// each action and its title, in listing order.
pub fn shell_palette_entries(
    cfg: &ShellConfigV1,
    ui: &ShellUiV1,
) -> Vec<(ShellActionV1, alloc::string::String)> {
    let windows = ui.palette.map(|palette| palette.windows);
    let windows = match (&windows, ui.palette) {
        (Some(windows), Some(palette)) => &windows[..palette.window_count as usize],
        _ => &[][..],
    };
    let lists = ui.palette.map_or(Lists::NONE, |palette| palette.lists);
    let programs = ui.palette.map_or(&[][..], |palette| palette.programs);
    entries(cfg, ui, windows, &lists, programs)
        .into_iter()
        .map(|entry| {
            (
                entry.action,
                alloc::string::String::from(entry.title.as_str()),
            )
        })
        .collect()
}

/// How well `title` answers `query`: `None` when it does not; otherwise
/// lower is better. Every word of the query has to be in the title, case
/// aside. A title that starts with the query comes first, then titles in
/// which each word starts a word.
fn rank(title: &str, query: &str) -> Option<u8> {
    let lower = |s: &str| -> ShellText {
        let mut out = ShellText::EMPTY;
        for ch in s.chars() {
            let _ = out.write_char(ch.to_ascii_lowercase());
        }
        out
    };
    let (title, query) = (lower(title), lower(query.trim()));
    let (title, query) = (title.as_str(), query.as_str());
    if query.is_empty() {
        return Some(1);
    }
    let mut at_word_starts = true;
    for word in query.split(' ').filter(|w| !w.is_empty()) {
        let mut found = false;
        let mut starts = false;
        for (at, _) in title.match_indices(word) {
            found = true;
            starts |= at == 0 || !title.as_bytes()[at - 1].is_ascii_alphanumeric();
        }
        if !found {
            return None;
        }
        at_word_starts &= starts;
    }
    Some(if title.starts_with(query) {
        0
    } else if at_word_starts {
        1
    } else {
        2
    })
}

/// `rank` of an entry, by its title or by its English words (`key`),
/// whichever answers better. What Undo and Redo name is what was done, in
/// the words that would do it: a query that does not ask for them by their
/// own name finds what does it first, and them after everything else.
fn ranked(action: ShellActionV1, title: &str, key: &str, query: &str) -> Option<u8> {
    let rank = match (rank(title, query), rank(key, query)) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    let asked = query.trim();
    let by_name = ["undo", "redo", "取り消す", "やり直す"].iter().any(|verb| {
        let n = verb
            .char_indices()
            .map(|(at, ch)| at + ch.len_utf8())
            .take_while(|&end| end <= asked.len())
            .last()
            .unwrap_or(0);
        n > 0 && asked.is_char_boundary(n) && asked[..n].eq_ignore_ascii_case(&verb[..n])
    });
    Some(match action {
        ShellActionV1::Undo | ShellActionV1::Redo if !asked.is_empty() && !by_name => 3,
        _ => rank,
    })
}

impl ShellPaletteV1 {
    /// The palette as it opens: nothing typed, everything listed.
    pub fn open(cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        Self {
            query: [0; QUERY_CAP],
            len: 0,
            preedit: ShellInputTextV1::EMPTY,
            selected: 0,
            total: 0,
            rows: [None; SHELL_PALETTE_ROWS],
            windows: [ShellWindowV1::EMPTY; SHELL_MAX_WINDOWS],
            window_count: 0,
            lists: Lists::NONE,
            sheet: ShellSheetV1::Commands,
            messages: [ShellNoticeV1::EMPTY; SHELL_MESSAGE_ROWS],
            first: 0,
            programs: &[],
        }
        .listed(cfg, ui)
    }

    /// The sheet as it opens on the copy of what the Mac recorded.
    pub fn open_mac(cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        Self {
            sheet: ShellSheetV1::Mac,
            ..Self::open(cfg, ui)
        }
        .listed(cfg, ui)
    }

    /// The sheet as it opens on the list of keys, at its top.
    pub fn open_keys(cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        Self {
            sheet: ShellSheetV1::Keys,
            ..Self::open(cfg, ui)
        }
        .listed(cfg, ui)
    }

    /// The sheet as it opens on the messages: nothing typed, the newest
    /// first.
    pub fn open_messages(cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        Self {
            sheet: ShellSheetV1::Messages,
            ..Self::open(cfg, ui)
        }
        .listed(cfg, ui)
    }

    /// What the sheet shows.
    pub const fn sheet(&self) -> ShellSheetV1 {
        self.sheet
    }

    /// The messages in view, newest first.
    pub fn messages(&self) -> &[ShellNoticeV1] {
        let shown = (self.total as usize)
            .saturating_sub(self.first as usize)
            .min(SHELL_MESSAGE_ROWS);
        &self.messages[..shown]
    }

    /// The sheet with what Undo and Redo would do, listed anew. The caller
    /// gives it once, when the palette opens.
    pub fn with_undo(
        mut self,
        cfg: &ShellConfigV1,
        ui: &ShellUiV1,
        undo: Option<&str>,
        redo: Option<&str>,
    ) -> Self {
        self.lists.undo = format::plain(undo.unwrap_or(""));
        self.lists.redo = format::plain(redo.unwrap_or(""));
        self.listed(cfg, ui)
    }

    /// The sheet with what was open before the restart, listed anew.
    pub fn with_again(mut self, cfg: &ShellConfigV1, ui: &ShellUiV1, names: &str) -> Self {
        self.lists.again = format::plain(names);
        self.listed(cfg, ui)
    }

    /// The palette of a desktop that keeps documents, with those to offer
    /// (id and title, the one used last first), listed anew.
    pub fn with_notes<'a>(
        mut self,
        cfg: &ShellConfigV1,
        ui: &ShellUiV1,
        notes: impl IntoIterator<Item = (u16, &'a str)>,
    ) -> Self {
        self.lists.notes = Notes::NONE;
        self.lists.notes.kept = true;
        for (slot, (id, title)) in notes.into_iter().take(PALETTE_NOTES).enumerate() {
            self.lists.notes.ids[slot] = id;
            self.lists.notes.titles[slot] = format::plain(title);
            self.lists.notes.count = slot as u8 + 1;
        }
        self.listed(cfg, ui)
    }

    /// Nothing was typed or chosen yet: the list may still be completed.
    pub fn untouched(&self) -> bool {
        self.sheet == ShellSheetV1::Commands
            && self.len == 0
            && self.selected == 0
            && self.first == 0
            && self.preedit.is_empty()
    }

    /// The sheet listed anew: something it lists from changed.
    pub fn relisted(self, cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        self.listed(cfg, ui)
    }

    /// The palette with these programs to offer, listed anew. The caller
    /// gives them once, when the palette opens.
    pub fn with_programs(
        mut self,
        cfg: &ShellConfigV1,
        ui: &ShellUiV1,
        programs: &'static [ShellOfferV1],
    ) -> Self {
        self.programs = programs;
        self.listed(cfg, ui)
    }

    /// The copy, or the list of keys, with its first item held where its
    /// last one is in view.
    pub fn held(mut self, layout: &ShellLayoutV1, mac: &ShellMacV1) -> Self {
        let layout = &layout.in_units();
        match self.sheet {
            ShellSheetV1::Mac => self.selected = mac_first(layout, &self, mac) as u8,
            ShellSheetV1::Keys => self.selected = keys_first(layout, &self) as u8,
            _ => {}
        }
        self
    }

    /// The palette with these windows to offer, listed anew. The caller
    /// gives them once, when the palette opens.
    pub fn with_windows(
        mut self,
        cfg: &ShellConfigV1,
        ui: &ShellUiV1,
        windows: &[ShellWindowV1],
    ) -> Self {
        let count = windows.len().min(SHELL_MAX_WINDOWS);
        self.windows = [ShellWindowV1::EMPTY; SHELL_MAX_WINDOWS];
        self.windows[..count].copy_from_slice(&windows[..count]);
        self.window_count = count as u8;
        self.listed(cfg, ui)
    }

    /// The command line the query stands for: what follows `>`. `None`
    /// while the query is not a command line or nothing follows the sign.
    pub fn command(&self) -> Option<ShellCommandV1> {
        self.query()
            .strip_prefix(COMMAND_SIGN)
            .and_then(ShellCommandV1::typed)
    }

    /// Offer a search only for a nonempty query and an installed Files.
    fn can_find_files(&self) -> bool {
        self.sheet == ShellSheetV1::Commands
            && !self.query().trim().is_empty()
            && !self.query().starts_with(COMMAND_SIGN)
            && self
                .programs
                .iter()
                .any(|p| p.command.as_str() == ShellFileSearchV1::PROGRAM)
    }

    pub fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.len as usize]).unwrap_or("")
    }

    /// The entry Enter runs.
    pub fn chosen(&self) -> Option<ShellActionV1> {
        self.rows
            .get(self.selected as usize)
            .copied()
            .flatten()
            .map(|row| row.action)
    }

    fn shown(&self) -> usize {
        self.rows.iter().flatten().count()
    }

    /// Fills the rows for the query and keeps the choice inside them.
    fn listed(mut self, cfg: &ShellConfigV1, ui: &ShellUiV1) -> Self {
        if let ShellSheetV1::Power { restart } = self.sheet {
            self.rows = [None; SHELL_PALETTE_ROWS];
            let verb = if restart {
                "再起動する"
            } else {
                "電源を切る"
            };
            for (i, (action, title)) in [
                (ShellActionV1::CancelPower, "やめる"),
                (ShellActionV1::ConfirmPower, verb),
            ]
            .into_iter()
            .enumerate()
            {
                self.rows[i] = Some(ShellPaletteRowV1 {
                    action,
                    title: format::plain(title),
                });
            }
            self.total = 2;
            return self;
        }
        if self.sheet == ShellSheetV1::Fix {
            return self.fixing();
        }
        if self.sheet == ShellSheetV1::Messages {
            return self.paged();
        }
        if matches!(self.sheet, ShellSheetV1::Mac | ShellSheetV1::Keys) {
            // Nothing is listed, typed or run there; `selected` is the
            // permit, or the line, the sheet starts with.
            self.rows = [None; SHELL_PALETTE_ROWS];
            return self;
        }
        let mut matched: Vec<(u8, ShellActionV1, ShellText)> =
            if self.query().starts_with(COMMAND_SIGN) {
                // A command line: the one thing to do with it is to run it.
                self.command()
                    .map(|command| {
                        let title = format::text(format_args!("実行: {}", command.as_str()));
                        (0, ShellActionV1::RunTyped, title)
                    })
                    .into_iter()
                    .collect()
            } else {
                let windows = &self.windows[..self.window_count as usize];
                entries(cfg, ui, windows, &self.lists, self.programs)
                    .into_iter()
                    .filter_map(|Entry { action, title, key }| {
                        ranked(action, title.as_str(), key.as_str(), self.query())
                            .map(|rank| (rank, action, title))
                    })
                    .collect()
            };
        // Stable: entries of one rank keep the order they are listed in.
        matched.sort_by_key(|(rank, ..)| *rank);
        // Last, so that it is never in the way, and always somewhere to go.
        if self.can_find_files() {
            let title = format::text(format_args!("ファイルから探す: {}", self.query().trim()));
            matched.push((u8::MAX, ShellActionV1::FindFiles, title));
        }
        self.total = matched.len().min(u16::MAX as usize) as u16;
        self.rows = [None; SHELL_PALETTE_ROWS];
        // `first` is how far the list has been gone down: never past its end.
        let last_page = matched.len().saturating_sub(SHELL_PALETTE_ROWS);
        self.first = usize::from(self.first).min(last_page) as u16;
        let page = matched.into_iter().skip(usize::from(self.first));
        for (row, (_, action, title)) in self.rows.iter_mut().zip(page) {
            *row = Some(ShellPaletteRowV1 { action, title });
        }
        self.selected = (self.selected as usize).min(self.shown().saturating_sub(1)) as u8;
        self
    }

    /// With this composed behind the query: shown in the field, and no
    /// part of what is looked for until it is committed.
    pub fn with_preedit(mut self, preedit: &[char]) -> Self {
        self.preedit = ShellInputTextV1::new(preedit.iter().copied());
        match self.sheet {
            ShellSheetV1::Fix => self.fixing(),
            _ => self,
        }
    }

    /// The one row of the sheet that tells a program what to make better:
    /// what it will be told.
    fn fixing(mut self) -> Self {
        let title = match (self.query().trim(), self.preedit.as_str()) {
            ("", "") => format::plain("一言を添えずに「直して」とだけ伝える"),
            (word, more) => format::text(format_args!("伝える: {word}{more}")),
        };
        self.rows = [None; SHELL_PALETTE_ROWS];
        self.rows[0] = Some(ShellPaletteRowV1 {
            action: ShellActionV1::SendFix,
            title,
        });
        self.total = 1;
        self
    }

    /// Fills the rows of messages for what was typed, and keeps the place
    /// in them inside what matches.
    fn paged(mut self) -> Self {
        let mut page = [ShellNoticeV1::EMPTY; SHELL_MESSAGE_ROWS];
        let (total, _) = history::with_shell_messages(|messages| {
            let total = messages.page(self.query(), 0, &mut []).0;
            let last = total.saturating_sub(1);
            self.first = (self.first as usize).min(last) as u16;
            messages.page(self.query(), self.first as usize, &mut page)
        });
        self.messages = page;
        self.total = total as u16;
        self.selected = 0;
        self
    }

    fn typed(mut self, ch: char) -> Self {
        let mut utf8 = [0u8; 4];
        let encoded = ch.encode_utf8(&mut utf8).as_bytes();
        let used = self.len as usize;
        if !ch.is_control() && used + encoded.len() <= QUERY_CAP {
            self.query[used..used + encoded.len()].copy_from_slice(encoded);
            self.len += encoded.len() as u8;
            self.selected = 0;
            self.first = 0;
        }
        self
    }

    fn erased(mut self) -> Self {
        let last = self.query().chars().next_back().map_or(0, char::len_utf8);
        let used = self.len as usize;
        self.query[used - last..used].fill(0);
        self.len -= last as u8;
        self.selected = 0;
        self.first = 0;
        self
    }

    /// Indices of the rows on screen, including the keyboard selection.
    fn visible_rows(&self, layout: &ShellLayoutV1) -> core::ops::Range<usize> {
        let count = rows_fitting(layout).min(self.shown());
        let end = count.max(self.selected as usize + 1).min(self.shown());
        end.saturating_sub(count)..end
    }

    /// The choice one entry up or down, the list following it; at either
    /// end it wraps around.
    fn moved(mut self, cfg: &ShellConfigV1, ui: &ShellUiV1, by: i32) -> Self {
        if self.sheet == ShellSheetV1::Messages {
            // Through the messages one at a time, as far as there are any.
            self.first = (i32::from(self.first) + by).clamp(0, i32::from(u16::MAX)) as u16;
            return self.paged();
        }
        if self.sheet == ShellSheetV1::Mac {
            // At most three permits and the notes behind them; the sheet
            // stops where its last item is in view.
            self.selected = (i32::from(self.selected) + by).clamp(0, MAC_LAST) as u8;
            return self;
        }
        if self.sheet == ShellSheetV1::Keys {
            // A line at a time, as far as there are lines; `held` stops it
            // where the last one is in view.
            let last = keys::LINES as i32 - 1;
            self.selected = (i32::from(self.selected) + by).clamp(0, last) as u8;
            return self;
        }
        let total = i32::from(self.total);
        if total > 0 {
            let first = i32::from(self.first);
            let at = (first + i32::from(self.selected) + by).rem_euclid(total);
            let first = first.clamp(at + 1 - SHELL_PALETTE_ROWS as i32, at).max(0);
            self.first = first as u16;
            self.selected = (at - first) as u8;
        }
        self.listed(cfg, ui)
    }
}

/// Does `action`: the composition and state after it, with the palette
/// closed.
pub fn shell_act(cfg: ShellConfigV1, ui: ShellUiV1, action: ShellActionV1) -> ShellOutcomeV1 {
    if action == ShellActionV1::Shelf {
        let there = super::updates::ShellUpdatesPressV1::Page(true);
        let ui = super::updates::pressed(cfg, ui, there).ui;
        return shell_act(cfg, ui, ShellActionV1::View(ShellViewV1::Updates));
    }
    let out = acted(cfg, ui, action);
    ShellOutcomeV1 {
        ui: super::parts::shell_parts_opened(super::settings::shell_settings_opened(
            &out.cfg, out.ui,
        )),
        ..out
    }
}

fn acted(cfg: ShellConfigV1, mut ui: ShellUiV1, action: ShellActionV1) -> ShellOutcomeV1 {
    use ShellActionV1 as A;
    let active_sheet = ui.palette.map(|p| p.sheet);
    let typed = ui.palette.and_then(|palette| palette.command());
    let find = ui
        .palette
        .as_ref()
        .is_some_and(ShellPaletteV1::can_find_files);
    let word = ui
        .palette
        .map(|palette| ShellInputTextV1::new(palette.query().trim().chars()));
    let programs = ui.palette.map_or(&[][..], |palette| palette.programs);
    ui.palette = None;
    let mut io = None;
    let mut focus = None;
    let mut run = None;
    let mut tile = None;
    let mut open = false;
    let mut close = None;
    let mut minimize = None;
    let mut arrange = None;
    let mut memo = None;
    let mut clear = false;
    // What a command prints is printed in the terminal, and a window lies
    // on the stage or over the terminal: both leave every other view.
    let to_terminal = |ui: &mut ShellUiV1| ui.view = ShellViewV1::Terminal;
    let to_stage = |ui: &mut ShellUiV1| ui.view = ui.ground();
    let cfg = match action {
        A::Theme(preset) => cfg.with_theme_kept(preset),
        A::Light(light) => cfg.with_light(light),
        A::Font(font) => cfg
            .with_theme_token(ShellThemeTokenV1::font, ShellThemeValueV1::Font(font))
            .unwrap_or(cfg),
        A::TextSize(step) => {
            let scale = if step == 0 {
                100
            } else {
                (cfg.theme.font_scale as i32 + step as i32).clamp(85, 120)
            };
            cfg.with_theme_token(
                ShellThemeTokenV1::font_scale,
                ShellThemeValueV1::Number(scale as u8),
            )
            .unwrap_or(cfg)
        }
        A::Side(side) => cfg.with_side(side),
        A::Panel(kind, shown) => cfg.with_panel_enabled(kind, shown),
        A::Trial(keep) => cfg.with_trial_ended(keep),
        A::Fix => {
            let sheet = ShellPaletteV1 {
                sheet: ShellSheetV1::Fix,
                ..ShellPaletteV1::open(&cfg, &ui)
            };
            ui.palette = Some(sheet.listed(&cfg, &ui));
            cfg
        }
        A::SendFix => {
            io = word.map(ShellIoV1::Fix);
            cfg
        }
        A::Edit(on) => {
            ui.edit = on;
            cfg
        }
        A::Motion(on) => cfg.with_motion(on),
        A::Tool(tool, shown) => cfg.with_tool(tool, shown).unwrap_or(cfg),
        A::View(view) => {
            clear = view == ShellViewV1::Home && ui.view == view;
            // The settings open afresh on what is in effect.
            if view != ui.view {
                ui.settings = None;
            }
            ui.view = view;
            if matches!(view, ShellViewV1::Terminal | ShellViewV1::Home) {
                focus = Some(ShellFocusV1::Terminal);
            }
            cfg
        }
        A::Shelf => return shell_act(cfg, ui, action),
        A::Rail(shown) => cfg.with_rail(shown),
        A::Save => {
            io = Some(ShellIoV1::Save);
            cfg
        }
        A::Load => {
            io = Some(ShellIoV1::Load);
            cfg
        }
        // What can be taken back is the caller's to take back: the record
        // of changes is beside the composition, not part of it.
        A::Undo => {
            io = Some(ShellIoV1::Undo);
            cfg
        }
        A::Redo => {
            io = Some(ShellIoV1::Redo);
            cfg
        }
        A::Picture(window) => {
            io = Some(ShellIoV1::Picture(window));
            cfg
        }
        A::Overview => {
            io = Some(ShellIoV1::Overview);
            cfg
        }
        // The home is behind it, with the clock it sets.
        A::Welcome => {
            ui.settings = None;
            ui.view = ShellViewV1::Home;
            io = Some(ShellIoV1::Welcome);
            cfg
        }
        A::Messages => {
            ui.palette = Some(ShellPaletteV1::open_messages(&cfg, &ui));
            cfg
        }
        A::Changes => {
            run = ShellCommandV1::new("shell changes");
            to_terminal(&mut ui);
            focus = Some(ShellFocusV1::Terminal);
            cfg
        }
        A::Clock(minutes) => cfg.with_utc_offset(minutes).unwrap_or(cfg),
        A::Open(open) => {
            match open {
                ShellOpenV1::Again => {
                    to_stage(&mut ui);
                    io = Some(ShellIoV1::Again);
                }
                ShellOpenV1::Terminal => {
                    return ShellOutcomeV1 {
                        open: true,
                        ..ShellOutcomeV1::of(cfg, ui)
                    };
                }
                ShellOpenV1::Palette => {
                    ui.palette = Some(ShellPaletteV1::open(&cfg, &ui));
                }
                ShellOpenV1::App(slot) => return shell_act(cfg, ui, A::Launch(slot)),
                ShellOpenV1::Program(at) => {
                    to_stage(&mut ui);
                    focus = (!ui.desk).then_some(ShellFocusV1::Terminal);
                    io = Some(ShellIoV1::Program(at));
                }
                ShellOpenV1::Note(id) => return shell_act(cfg, ui, A::Note(id)),
                ShellOpenV1::Memo => return shell_act(cfg, ui, A::Memo),
                ShellOpenV1::Messages => return shell_act(cfg, ui, A::Messages),
                ShellOpenV1::System => {
                    if let Some(view) = start::view_of(open) {
                        ui.view = view;
                    }
                }
            }
            cfg
        }
        A::Reset => ShellConfigV1::DEFAULT,
        A::NewWindow => {
            to_stage(&mut ui);
            open = true;
            cfg
        }
        A::Launch(slot) => {
            run = cfg
                .apps
                .get(slot as usize)
                .filter(|app| app.is_defined())
                .map(|app| app.command);
            if let Some(command) = &run {
                ui.view = ui.stage_of(command);
                focus = (ui.view == ShellViewV1::Terminal).then_some(ShellFocusV1::Terminal);
            }
            cfg
        }
        A::Program(slot) => {
            run = programs.get(slot as usize).map(|program| program.command);
            if let Some(command) = &run {
                ui.view = ui.stage_of(command);
                focus = (ui.view == ShellViewV1::Terminal).then_some(ShellFocusV1::Terminal);
            }
            cfg
        }
        A::FindFiles => {
            if let Some(query) = word.filter(|_| find) {
                to_stage(&mut ui);
                io = Some(ShellIoV1::FindFiles(ShellFileSearchV1(query)));
            }
            cfg
        }
        A::RunTyped => {
            run = typed;
            if let Some(command) = &run {
                ui.view = ui.stage_of(command);
                focus = (ui.view == ShellViewV1::Terminal).then_some(ShellFocusV1::Terminal);
            }
            cfg
        }
        A::Window(id) => {
            to_stage(&mut ui);
            focus = Some(ShellFocusV1::WindowId(id));
            cfg
        }
        A::Tile(id, on) => {
            // Either way the window is what the user wants in front now.
            to_stage(&mut ui);
            tile = Some((id, on));
            focus = Some(ShellFocusV1::WindowId(id));
            cfg
        }
        A::Split(id, side) => {
            let shows = ShellPaneV1::Window(id);
            let panes = match ui.panes {
                None => Some(ShellPanesV1::pair(ShellPaneV1::Terminal, shows, side)),
                Some(panes) => panes.moved(
                    panes.pane_of(ShellPaneV1::Terminal).unwrap_or(0),
                    side,
                    shows,
                ),
            };
            // Without room for another pane nothing changes.
            if let Some(panes) = panes {
                to_terminal(&mut ui);
                ui.panes = Some(panes);
                tile = Some((id, true));
                focus = Some(ShellFocusV1::WindowId(id));
            }
            cfg
        }
        A::Unsplit => {
            ui.panes = None;
            cfg
        }
        A::Arrange(id) => {
            to_stage(&mut ui);
            arrange = Some(id);
            cfg
        }
        A::Minimize(id) => {
            minimize = Some(id);
            cfg
        }
        A::CloseWindow(id) => {
            close = Some(id);
            cfg
        }
        A::Memo => {
            to_stage(&mut ui);
            memo = Some(ShellMemoV1::Last);
            cfg
        }
        A::Note(id) => {
            to_stage(&mut ui);
            memo = Some(ShellMemoV1::Note(id));
            cfg
        }
        A::Files => {
            to_stage(&mut ui);
            io = Some(ShellIoV1::Files);
            cfg
        }
        A::ShutDown | A::Restart => {
            let mut sheet = ShellPaletteV1::open(&cfg, &ui);
            sheet.sheet = ShellSheetV1::Power {
                restart: action == A::Restart,
            };
            ui.palette = Some(sheet.listed(&cfg, &ui));
            cfg
        }
        A::CancelPower => cfg,
        A::ConfirmPower => {
            if let Some(ShellSheetV1::Power { restart }) = active_sheet {
                io = Some(if restart {
                    ShellIoV1::Restart
                } else {
                    ShellIoV1::ShutDown
                });
            }
            cfg
        }
        A::Mac => {
            ui.palette = Some(ShellPaletteV1::open_mac(&cfg, &ui));
            cfg
        }
        A::Keys => {
            ui.palette = Some(ShellPaletteV1::open_keys(&cfg, &ui));
            cfg
        }
    };
    ShellOutcomeV1 {
        cfg,
        ui,
        io,
        focus,
        run,
        tile,
        open,
        close,
        minimize,
        arrange,
        reorder: None,
        memo,
        clear,
    }
}

/// Opens the sheet on the messages, or closes it when it shows them.
pub fn shell_messages_toggled(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    ui.palette = match ui.palette {
        Some(open) if open.sheet == ShellSheetV1::Messages => None,
        _ => Some(ShellPaletteV1::open_messages(&cfg, &ui)),
    };
    ShellOutcomeV1::of(cfg, ui)
}

/// Opens the sheet on the copy of what the Mac recorded, or closes it when
/// it shows that.
pub fn shell_mac_sheet(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    ui.palette = match ui.palette {
        Some(open) if open.sheet == ShellSheetV1::Mac => None,
        _ => Some(ShellPaletteV1::open_mac(&cfg, &ui)),
    };
    ShellOutcomeV1::of(cfg, ui)
}

/// Opens the sheet on the list of keys, or closes it when it shows that.
pub fn shell_keys_toggled(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    ui.palette = match ui.palette {
        Some(open) if open.sheet == ShellSheetV1::Keys => None,
        _ => Some(ShellPaletteV1::open_keys(&cfg, &ui)),
    };
    ShellOutcomeV1::of(cfg, ui)
}

/// Opens the palette, or closes it when it is open.
pub fn shell_palette_toggled(cfg: ShellConfigV1, mut ui: ShellUiV1) -> ShellOutcomeV1 {
    ui.palette = match ui.palette {
        Some(_) => None,
        None => Some(ShellPaletteV1::open(&cfg, &ui)),
    };
    ShellOutcomeV1::of(cfg, ui)
}

/// What a key does to the open palette. Without a palette nothing changes.
pub fn shell_palette_key(
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    key: ShellPaletteKeyV1,
) -> ShellOutcomeV1 {
    let Some(palette) = ui.palette else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    ui.palette = match key {
        // The key that opens the list of keys closes it, as Enter and Esc
        // do.
        ShellPaletteKeyV1::Char('?') | ShellPaletteKeyV1::Enter
            if palette.sheet == ShellSheetV1::Keys =>
        {
            None
        }
        // The copy and the list of keys can be read and closed; nothing is
        // typed into them and nothing is run from them.
        ShellPaletteKeyV1::Char(_) | ShellPaletteKeyV1::Backspace
            if matches!(
                palette.sheet,
                ShellSheetV1::Mac | ShellSheetV1::Power { .. } | ShellSheetV1::Keys
            ) =>
        {
            Some(palette)
        }
        ShellPaletteKeyV1::Enter if palette.sheet == ShellSheetV1::Mac => None,
        ShellPaletteKeyV1::Char(ch) => Some(palette.typed(ch).listed(&cfg, &ui)),
        ShellPaletteKeyV1::Backspace => Some(palette.erased().listed(&cfg, &ui)),
        ShellPaletteKeyV1::Up => Some(palette.moved(&cfg, &ui, -1)),
        ShellPaletteKeyV1::Down => Some(palette.moved(&cfg, &ui, 1)),
        ShellPaletteKeyV1::Esc => None,
        // There is nothing to run among the messages.
        ShellPaletteKeyV1::Enter if palette.sheet == ShellSheetV1::Messages => None,
        ShellPaletteKeyV1::Enter => {
            return match palette.chosen() {
                Some(action) => shell_act(cfg, ui, action),
                // Nothing matches: Enter leaves the palette as it is.
                None => ShellOutcomeV1::of(cfg, ui),
            };
        }
    };
    ShellOutcomeV1::of(cfg, ui)
}

// ---- geometry -----------------------------------------------------------------

/// Rows the sheet has room for on this layout.
fn rows_fitting(layout: &ShellLayoutV1) -> usize {
    let m = sizes(layout);
    let room = layout.main.h - m.top - m.field - m.pad * 2 - m.foot - 16;
    ((room / m.row).max(1) as usize).min(SHELL_PALETTE_ROWS)
}

/// Messages the sheet has room for on this layout.
fn messages_fitting(layout: &ShellLayoutV1) -> usize {
    let m = sizes(layout);
    let room = layout.main.h - m.top - m.field - m.pad * 2 - m.foot - 16;
    ((room / m.message).max(1) as usize).min(SHELL_MESSAGE_ROWS)
}

/// The sheet: centered at the top of the work area and inside it, so that
/// no region of the shell's own refresh ever lies under it.
fn sheet_rect(layout: &ShellLayoutV1, sheet: ShellSheetV1) -> ShellRect {
    let m = sizes(layout);
    let (w, rows) = match sheet {
        ShellSheetV1::Mac => return mac::sheet_rect(layout, None),
        ShellSheetV1::Keys => return keys::sheet_rect(layout),
        ShellSheetV1::Power { .. } => (m.w, 2 * m.row),
        ShellSheetV1::Fix => (m.w, m.row),
        ShellSheetV1::Commands => (m.w, rows_fitting(layout) as i32 * m.row),
        ShellSheetV1::Messages => (m.messages_w, messages_fitting(layout) as i32 * m.message),
    };
    let w = w.min(layout.main.w - 48).max(0);
    ShellRect {
        x: layout.main.x + (layout.main.w - w) / 2,
        y: layout.main.y + m.top,
        w,
        h: m.field + m.pad * 2 + rows + m.foot,
    }
}

/// Where the open sheet lies now. Over the windows of a desk it is as high
/// as what it lists; on the bench it keeps its size.
fn sheet_of(layout: &ShellLayoutV1, palette: &ShellPaletteV1, mac: &ShellMacV1) -> ShellRect {
    let m = sizes(layout);
    let whole = sheet_rect(layout, palette.sheet);
    let rows = match palette.sheet {
        ShellSheetV1::Mac => {
            return mac::sheet_rect(layout, Some((mac, mac_first(layout, palette, mac))));
        }
        ShellSheetV1::Commands if floats(layout) => {
            palette.visible_rows(layout).len().max(1) as i32 * m.row
        }
        ShellSheetV1::Messages if floats(layout) => {
            let listed = palette.messages().len().min(messages_fitting(layout));
            listed.max(1) as i32 * m.message
        }
        _ => return whole,
    };
    ShellRect {
        h: m.field + m.pad * 2 + rows + m.foot,
        ..whole
    }
}

/// What any of the sheets covers: every one of them lies inside it. A
/// sheet left out would leave its pixels behind when only this is redrawn.
pub(super) fn sheet_cover(layout: &ShellLayoutV1) -> ShellRect {
    let [commands, messages, mac, keys] = [
        ShellSheetV1::Commands,
        ShellSheetV1::Messages,
        ShellSheetV1::Mac,
        ShellSheetV1::Keys,
    ]
    .map(|s| sheet_rect(layout, s));
    let (mut x0, mut y0) = (commands.x, commands.y);
    let (mut x1, mut y1) = (commands.right(), commands.bottom());
    for r in [messages, mac, keys] {
        (x0, y0) = (x0.min(r.x), y0.min(r.y));
        (x1, y1) = (x1.max(r.right()), y1.max(r.bottom()));
    }
    ShellRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// Where the chosen entry stands: in the list of commands, or among the
/// answers of the power sheet. `None` for the sheets without one.
pub(super) fn chosen_rect(layout: &ShellLayoutV1, palette: &ShellPaletteV1) -> Option<ShellRect> {
    match palette.sheet {
        ShellSheetV1::Commands | ShellSheetV1::Fix => {
            let visible = palette.visible_rows(layout);
            let at = palette.selected as usize;
            (visible.contains(&at) && palette.rows[at].is_some())
                .then(|| row_rect(layout, at - visible.start))
        }
        ShellSheetV1::Power { .. } => palette
            .rows
            .get(palette.selected as usize)
            .copied()
            .flatten()
            .map(|_| row_rect(layout, palette.selected as usize)),
        _ => None,
    }
}

fn row_rect(layout: &ShellLayoutV1, row: usize) -> ShellRect {
    let m = sizes(layout);
    let sheet = sheet_rect(layout, ShellSheetV1::Commands);
    ShellRect {
        x: sheet.x + m.side,
        y: sheet.y + m.field + m.pad + row as i32 * m.row,
        w: sheet.w - m.side * 2,
        h: m.row,
    }
}

/// The part of the open palette at a point: an entry, the sheet around the
/// entries, or everything else, which closes the palette.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    palette: &ShellPaletteV1,
    mac: &ShellMacV1,
    x: i32,
    y: i32,
) -> ShellHitV1 {
    if !sheet_of(layout, palette, mac).contains(x, y) {
        return ShellHitV1::Scrim;
    }
    if matches!(
        palette.sheet,
        ShellSheetV1::Mac | ShellSheetV1::Messages | ShellSheetV1::Keys
    ) {
        return ShellHitV1::Sheet;
    }
    for (slot, row) in palette.visible_rows(layout).enumerate() {
        if row_rect(layout, slot).contains(x, y) {
            return ShellHitV1::PaletteRow(row as u8);
        }
    }
    ShellHitV1::Sheet
}

/// The item the copy starts with: what was chosen, as far as the last item
/// stays in view.
fn mac_first(layout: &ShellLayoutV1, palette: &ShellPaletteV1, mac: &ShellMacV1) -> usize {
    (palette.selected as usize).min(mac::sheet_last_first(layout, mac))
}

/// The line the list of keys starts with: what was chosen, as far as the
/// last line stays in view.
fn keys_first(layout: &ShellLayoutV1, palette: &ShellPaletteV1) -> usize {
    (palette.selected as usize).min(keys::last_first(layout))
}

// ---- drawing ------------------------------------------------------------------

/// Draws the open palette over the work area. Expects the finished surface
/// underneath; draws nothing while the palette is closed.
pub(super) fn draw(surface: &mut Surface<'_>, layout: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    let Some(palette) = snap.ui.palette.filter(|_| !floats(layout)) else {
        // On a desk it lies over the windows (`search`).
        return;
    };
    let m = &BENCH;
    let th = surface.th;
    let live = layout.accent;
    // The work area steps back, corners included.
    paint::fill_round_rect(surface, layout.main, th.radius(), th.ground, 132);
    if palette.sheet == ShellSheetV1::Mac {
        let first = mac_first(layout, &palette, &snap.mac);
        mac::draw_sheet(surface, layout, snap, first);
        return;
    }
    if palette.sheet == ShellSheetV1::Keys {
        keys::draw_sheet(surface, layout, keys_first(layout, &palette));
        return;
    }
    let sheet = sheet_rect(layout, palette.sheet);
    widgets::sheet(surface, sheet);

    let field_cy = sheet.y + m.field / 2;
    if let ShellSheetV1::Power { restart } = palette.sheet {
        let question = power_question(snap, restart);
        paint::text(
            surface,
            sheet.x + 18,
            th.text_top(field_cy, 14),
            th.text(14, th.ink),
            question,
            sheet.w - 36,
        );
        if let Some(r) = chosen_rect(layout, &palette) {
            let touch = snap.ui.touch(ShellHitV1::PaletteRow(palette.selected));
            widgets::chosen_row(
                surface,
                super::pointer::chosen_drawn(&snap.ui, r),
                live,
                touch,
            );
        }
        for (i, row) in palette.rows.iter().flatten().enumerate() {
            let r = row_rect(layout, i);
            let touch = snap.ui.touch(ShellHitV1::PaletteRow(i as u8));
            widgets::list_row_words(
                surface,
                r,
                row.title(),
                (i == palette.selected as usize).then_some("Enter"),
                i == palette.selected as usize,
                touch,
            );
        }
        return;
    }
    let (sign, invitation) = match palette.sheet {
        ShellSheetV1::Power { .. } | ShellSheetV1::Mac | ShellSheetV1::Keys => return,
        ShellSheetV1::Commands => (Icon::Search, "打って探す。> で始めるとコマンドを実行"),
        ShellSheetV1::Messages => (Icon::Bell, "起動からの知らせ。打って絞り込む"),
        ShellSheetV1::Fix => (Icon::Messages, "どう直しますか（例: 1 秒あたりにして）"),
    };
    widgets::icon(surface, sign, sheet.x + 24, field_cy, th.ink_soft);
    let text_x = sheet.x + 44;
    let text_w = sheet.w - 44 - 70;
    let composing = th.text(14, th.attention);
    let (query, preedit) = fitting_end(&palette, &th, 14, text_w);
    let caret_x = if query.is_empty() && preedit.is_empty() {
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(field_cy, 14),
            th.text(14, th.ink_faint),
            invitation,
            text_w,
        );
        text_x
    } else {
        let top = th.text_top(field_cy, 14);
        let typed_w = paint::text(surface, text_x, top, th.text(14, th.ink), query, text_w);
        let behind = text_x + typed_w;
        behind + paint::text(surface, behind, top, composing, preedit, text_w - typed_w) + 1
    };
    paint::fill_rect(
        surface,
        ShellRect {
            x: caret_x,
            y: field_cy - 9,
            w: 2,
            h: 18,
        },
        live,
    );
    let mut count = ShellText::EMPTY;
    if palette.sheet != ShellSheetV1::Fix {
        let _ = write!(count, "{}", palette.total);
    }
    let _ = paint::text_right(
        surface,
        sheet.right() - 18,
        th.text_top(field_cy, 11),
        th.text(11, th.ink_faint),
        count.as_str(),
        50,
    );
    super::widgets::rule(
        surface,
        ShellRect {
            x: sheet.x + 1,
            y: sheet.y + m.field - 1,
            w: sheet.w - 2,
            h: 1,
        },
    );

    if palette.sheet == ShellSheetV1::Messages {
        draw_messages(
            surface,
            layout,
            sheet,
            &palette,
            snap.uptime_ms,
            snap.boot_ms,
        );
        return;
    }

    let fitting = rows_fitting(layout);
    // The wash of the chosen entry first, so that it slides under the
    // words of the entries it passes.
    if let Some(r) = chosen_rect(layout, &palette) {
        let touch = snap.ui.touch(ShellHitV1::PaletteRow(palette.selected));
        widgets::chosen_row(
            surface,
            super::pointer::chosen_drawn(&snap.ui, r),
            live,
            touch,
        );
    }
    for (slot, at) in palette.visible_rows(layout).enumerate() {
        let Some(row) = palette.rows[at] else {
            continue;
        };
        let r = row_rect(layout, slot);
        let selected = at == palette.selected as usize;
        let touch = snap.ui.touch(ShellHitV1::PaletteRow(at as u8));
        widgets::list_row_words(
            surface,
            r,
            row.title(),
            selected.then_some("Enter"),
            selected,
            touch,
        );
    }
    if palette.total == 0 {
        let r = row_rect(layout, 0);
        let _ = paint::text(
            surface,
            r.x + 12,
            th.text_top(r.y + r.h / 2, 13),
            th.text(13, th.ink_faint),
            "合う項目はありません",
            r.w - 24,
        );
    }

    let foot_cy = sheet.bottom() - m.foot / 2;
    super::widgets::rule(
        surface,
        ShellRect {
            x: sheet.x + 1,
            y: sheet.bottom() - m.foot,
            w: sheet.w - 2,
            h: 1,
        },
    );
    let _ = paint::text(
        surface,
        sheet.x + 18,
        th.text_top(foot_cy, 11),
        th.text(11, th.ink_faint),
        "↑↓ 選ぶ\u{3000}Enter 実行\u{3000}Esc 閉じる",
        sheet.w - 36,
    );
    if palette.total as usize > fitting {
        let mut more = ShellText::EMPTY;
        let _ = write!(more, "ほか {} 件", palette.total as usize - fitting);
        let _ = paint::text_right(
            surface,
            sheet.right() - 18,
            th.text_top(foot_cy, 11),
            th.text(11, th.ink_faint),
            more.as_str(),
            90,
        );
    }
}

/// What the power sheet asks.
fn power_question(snap: &ShellSnapshotV1, restart: bool) -> &'static str {
    if snap.unsaved_notes {
        "保存していないノートがあります。先に保存してください。"
    } else if restart {
        "再起動しますか？"
    } else {
        "電源を切りますか？"
    }
}

/// The query and what is composed behind it, as far as `w` has room for them
/// at `size`: a field too narrow for both shows their end, where the caret
/// is.
fn fitting_end<'a>(
    palette: &'a ShellPaletteV1,
    th: &ShellThemeV1,
    size: u16,
    w: i32,
) -> (&'a str, &'a str) {
    let style = th.text(size, th.ink);
    let mut query = palette.query();
    let mut preedit = palette.preedit.as_str();
    loop {
        let long = if query.is_empty() {
            &mut preedit
        } else {
            &mut query
        };
        let first = long.chars().next().map_or(0, char::len_utf8);
        let shorter = &long[first..];
        if first == 0 || paint::measure(query, style) + paint::measure(preedit, style) <= w {
            return (query, preedit);
        }
        if query.is_empty() {
            preedit = shorter;
        } else {
            query = shorter;
        }
    }
}

/// The messages in view: what kind each is, its words, and how long ago it
/// was.
fn draw_message_rows(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    sheet: ShellRect,
    palette: &ShellPaletteV1,
    now_ms: u64,
    boot_ms: u64,
) {
    let th = surface.th;
    let m = sizes(layout);
    let (size, small) = if floats(layout) { (14, 12) } else { (13, 12) };
    let first_cy = sheet.y + m.field + m.pad + m.message / 2;
    let shown = palette.messages();
    for (at, message) in shown.iter().take(messages_fitting(layout)).enumerate() {
        let cy = first_cy + at as i32 * m.message;
        let color = match message.kind {
            ShellNoticeKindV1::Info => layout.accent,
            ShellNoticeKindV1::Ok => th.ok,
            ShellNoticeKindV1::Attention => th.attention,
        };
        paint::fill_circle(surface, (sheet.x + 24) as f32, cy as f32, 3.0, color, 255);
        let age = notices::age(now_ms.saturating_sub(message.at_ms));
        let _ = paint::text_right(
            surface,
            sheet.right() - 18,
            th.text_top(cy, small),
            th.text(small, th.ink_faint),
            age.as_str(),
            80,
        );
        let up_w = paint::text_right(
            surface,
            sheet.right() - 18 - 72,
            th.text_top(cy, small),
            th.text(small, th.ink_faint),
            // Time since this boot: the counter runs on across `restart`.
            format::uptime(message.at_ms.saturating_sub(boot_ms)).as_str(),
            80,
        );
        let _ = paint::text(
            surface,
            sheet.x + 40,
            th.text_top(cy, size),
            th.text(size, th.ink),
            message.text.as_str(),
            sheet.w - 40 - 18 - 72 - up_w - 16,
        );
    }
    if shown.is_empty() {
        let _ = paint::text(
            surface,
            sheet.x + 18,
            th.text_top(first_cy, size),
            th.text(size, th.ink_faint),
            if palette.query().is_empty() {
                "起動から知らせはありません"
            } else {
                "合う知らせはありません"
            },
            sheet.w - 36,
        );
    }
}

/// The rows and the foot of the bench's sheet while it shows the messages.
fn draw_messages(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    sheet: ShellRect,
    palette: &ShellPaletteV1,
    now_ms: u64,
    boot_ms: u64,
) {
    let th = surface.th;
    let m = sizes(layout);
    draw_message_rows(surface, layout, sheet, palette, now_ms, boot_ms);
    let foot_cy = sheet.bottom() - m.foot / 2;
    super::widgets::rule(
        surface,
        ShellRect {
            x: sheet.x + 1,
            y: sheet.bottom() - m.foot,
            w: sheet.w - 2,
            h: 1,
        },
    );
    let _ = paint::text(
        surface,
        sheet.x + 18,
        th.text_top(foot_cy, 11),
        th.text(11, th.ink_faint),
        "↑↓ 送る\u{3000}Esc 閉じる\u{3000}次の起動までは残ります",
        sheet.w - 130,
    );
    let fitting = messages_fitting(layout);
    let below = (palette.total as usize).saturating_sub(palette.first as usize + fitting);
    if below > 0 {
        let mut more = ShellText::EMPTY;
        let _ = write!(more, "前に {below} 件");
        let _ = paint::text_right(
            surface,
            sheet.right() - 18,
            th.text_top(foot_cy, 11),
            th.text(11, th.ink_faint),
            more.as_str(),
            90,
        );
    }
}
