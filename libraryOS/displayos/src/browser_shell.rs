//! Bind the native shell's hit testing, tabs, panes and command palette to a
//! browser display session.
//!
//! The browser has no window manager. What the native compositor does with
//! a shell outcome (`ui/shell_palette.rs`) is done here for the windows a
//! browser session has: its further terminals. They are tiles of the work
//! area like native terminal windows: one fills it, or each stands in its
//! pane, in the frame the shell gives a window, and they arrive and leave
//! as grains.
use super::{DESKTOP, browser_frame, cursor_art, desktop_layout, shell};
use std::cell::{Cell, RefCell};

const TERMINALS: [&str; 4] = shell::SHELL_TERMINAL_TITLES;
use super::browser_terminal::Editor;
thread_local! {
    static SNAPSHOT: Cell<shell::ShellSnapshotV1> = const { Cell::new(shell::ShellSnapshotV1::EMPTY) };
    static ACTIVE: Cell<usize> = const { Cell::new(0) };
    static PARKED: RefCell<[Option<Editor>; 4]> = const { RefCell::new([None,None,None,None]) };
    static COMMAND: RefCell<String> = const { RefCell::new(String::new()) };
    static CITY_REQUEST: Cell<bool> = const { Cell::new(false) };
    static CITY_VISIBLE: Cell<bool> = const { Cell::new(false) };
    /// Where the button went down, while it is down on a part of the shell.
    static PRESS: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    /// Where the pointer was last seen; negative outside the surface.
    static POINTER: Cell<(i32, i32)> = const { Cell::new((-1, -1)) };
    /// The motion clock as last heard from the page.
    static CLOCK: Cell<u64> = const { Cell::new(0) };
    static NOTICES: Cell<shell::ShellNoticesV1> = const { Cell::new(shell::ShellNoticesV1::EMPTY) };
    static TAB_ORDER: Cell<[u16; shell::SHELL_MAX_WINDOWS]> = const { Cell::new([0; shell::SHELL_MAX_WINDOWS]) };
    /// The terminal that filled the work area before the one arriving now.
    static BEHIND: Cell<usize> = const { Cell::new(0) };
}

/// The id a window made by the page (a tool, a client's window) arrives or
/// leaves under: no terminal has it.
const PAGE_WINDOW: u16 = 100;

pub(super) fn last_snapshot() -> shell::ShellSnapshotV1 {
    SNAPSHOT.get()
}

pub(super) fn active_terminal() -> usize {
    ACTIVE.get()
}

pub(super) fn note_clock(now_ms: u64) {
    CLOCK.set(now_ms);
}

/// How far the pointer moved since the button went down on the shell.
pub(super) fn carried() -> Option<(i32, i32)> {
    let (px, py) = PRESS.get()?;
    let (x, y) = POINTER.get();
    Some((x - px, y - py))
}

fn exists(index: usize) -> bool {
    index == 0 || ACTIVE.get() == index || PARKED.with_borrow(|slots| slots[index].is_some())
}

/// Runs `f` with terminal `index`: the one with the keyboard lives in the
/// desktop, the others are parked.
pub(super) fn with_editor<R>(index: usize, f: impl FnOnce(&Editor) -> R) -> Option<R> {
    if ACTIVE.get() == index {
        Some(DESKTOP.with_borrow(|desk| f(&desk.editor)))
    } else {
        PARKED.with_borrow(|slots| slots.get(index)?.as_ref().map(f))
    }
}

pub(super) fn with_editor_mut<R>(index: usize, f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
    if ACTIVE.get() == index {
        Some(DESKTOP.with_borrow_mut(|desk| f(&mut desk.editor)))
    } else {
        PARKED.with_borrow_mut(|slots| slots.get_mut(index)?.as_mut().map(f))
    }
}

/// A tab can lose focus, move or close while a program runs. Its editor
/// owns the ticket, not the window number or whichever tab now has focus.
pub(super) fn ticket_owner(ticket: u32) -> Option<usize> {
    if ticket == 0 {
        return None;
    }
    (0..TERMINALS.len()).find(|&i| with_editor(i, |editor| editor.ticket) == Some(ticket))
}

/// Where a terminal stands in a frame.
#[derive(Clone, Copy)]
pub(super) enum Place {
    /// The shell's own terminal: its card, with this text grid.
    Card(shell::ShellRect),
    /// A further terminal: a window at `rect` with this text grid.
    Window {
        rect: shell::ShellRect,
        grid: shell::ShellRect,
    },
}

/// The terminals a frame laid out as `layout` shows, by index, and where.
/// The window that is `arriving` is not shown yet: what it takes the place
/// of is.
pub(super) fn shown_terminals(
    layout: &shell::ShellLayoutV1,
    arriving: Option<u16>,
) -> Vec<(usize, Place)> {
    let mut shown = Vec::new();
    if layout.view != shell::ShellViewV1::Terminal || layout.term.is_none() {
        // Another view than the terminal has the work area.
        return shown;
    }
    let window = |index: usize, rect: shell::ShellRect| {
        layout
            .window_grid(rect)
            .map(|grid| (index, Place::Window { rect, grid }))
    };
    if layout.paned() {
        for place in layout.panes.iter().flatten() {
            match place.shows {
                shell::ShellPaneV1::Terminal => {
                    shown.extend(layout.term.map(|grid| (0, Place::Card(grid))));
                }
                shell::ShellPaneV1::Window(id @ 2..=4)
                    if exists(usize::from(id) - 1) && arriving != Some(id) =>
                {
                    shown.extend(window(usize::from(id) - 1, place.rect));
                }
                shell::ShellPaneV1::Window(_) => {}
            }
        }
        return shown;
    }
    let mut index = ACTIVE.get();
    if arriving == Some(index as u16 + 1) {
        index = Some(BEHIND.get()).filter(|i| exists(*i)).unwrap_or(0);
    }
    if index == 0 {
        shown.extend(layout.term.map(|grid| (0, Place::Card(grid))));
    } else {
        shown.extend(window(index, layout.work_area()));
    }
    shown
}

/// The text grid of the terminal with the keyboard, if it is shown.
pub(super) fn active_grid(layout: &shell::ShellLayoutV1) -> Option<shell::ShellRect> {
    let active = ACTIVE.get();
    shown_terminals(layout, None)
        .into_iter()
        .find(|(index, _)| *index == active)
        .map(|(_, place)| match place {
            Place::Card(grid) | Place::Window { grid, .. } => grid,
        })
}

/// A terminal window as it stands at rest, for the shell to draw its frame.
pub(super) fn window_at_rest(
    index: usize,
    rect: shell::ShellRect,
    body: [u8; 3],
) -> shell::ShellFxV1 {
    window_fx(true, index, rect, body, (rect.x, rect.y))
}

fn window_fx(
    enter: bool,
    index: usize,
    rect: shell::ShellRect,
    body: [u8; 3],
    origin: (i32, i32),
) -> shell::ShellFxV1 {
    let cfg = shell::shell_config();
    let chrome = shell::ShellChromeV1::of(&cfg.theme, cfg.accent());
    let focused = usize::from(ACTIVE.get() == index);
    shell::ShellFxV1 {
        kind: if enter {
            shell::ShellFxKindV1::Enter
        } else {
            shell::ShellFxKindV1::Leave
        },
        window: index as u16 + 1,
        rect,
        origin,
        title: TERMINALS.get(index).copied().unwrap_or(""),
        look: shell::ShellFxLookV1 {
            title_h: chrome.title_h,
            title_bg: chrome.title_bg[focused],
            title_ink: chrome.title_ink[focused],
            border: chrome.border[focused],
            body: Some(body),
            // The browser has no window manager to answer the buttons.
            buttons: None,
        },
        started_ms: CLOCK.get(),
        grains: cfg.motion,
    }
}

/// Where terminal `index` stands as a window in `layout`, while it is shown.
fn window_rect(layout: &shell::ShellLayoutV1, index: usize) -> Option<shell::ShellRect> {
    shown_terminals(layout, None)
        .into_iter()
        .find_map(|(shown, place)| match place {
            Place::Window { rect, .. } if shown == index => Some(rect),
            _ => None,
        })
}

/// Where something the user asked for comes from: where the pointer is,
/// or the middle of the top bar when it is not over the shell.
fn asked_at(layout: &shell::ShellLayoutV1) -> (i32, i32) {
    let (x, y) = POINTER.get();
    if x >= 0 && y >= 0 {
        (x, y)
    } else {
        shell::shell_fx_origin(layout, None, 0, None)
    }
}

fn terminal_windows() -> ([shell::ShellWindowV1; 3], usize) {
    let active = ACTIVE.get();
    let layout = desktop_layout(&shell::shell_config());
    let shown = layout.map_or(Vec::new(), |layout| shown_terminals(&layout, None));
    let mut windows = [shell::ShellWindowV1::EMPTY; 3];
    let mut count = 0;
    for i in 1..TERMINALS.len() {
        if exists(i) {
            windows[count] = shell::ShellWindowV1 {
                id: i as u16 + 1,
                title: TERMINALS[i],
                focused: active == i,
                visible: shown.iter().any(|(index, _)| *index == i),
                external: false,
                tiled: true,
            };
            count += 1;
        }
    }
    (windows, count)
}

pub(super) fn record_snapshot(snap: &mut shell::ShellSnapshotV1) {
    let (windows, count) = terminal_windows();
    for window in &windows[..count] {
        let at = usize::from(snap.window_count);
        if at < snap.windows.len() {
            snap.windows[at] = *window;
            snap.window_count += 1;
        }
    }
    snap.notices = NOTICES.get();
    snap.tab_order = TAB_ORDER.get();
    SNAPSHOT.set(*snap);
    // Only the displayed snapshot sees the spatial surface. Hit testing,
    // editor ownership and the return layout keep the underlying shell.
    if CITY_VISIBLE.get() {
        snap.ui.view = shell::ShellViewV1::City;
    }
}

fn focus(next: usize) {
    let active = ACTIVE.get();
    if next == active {
        return;
    }
    PARKED.with_borrow_mut(|slots| {
        if let Some(editor) = slots[next].take() {
            DESKTOP.with_borrow_mut(|d| {
                slots[active] = Some(std::mem::replace(&mut d.editor, editor))
            });
            ACTIVE.set(next);
        }
    });
}

fn notify(kind: shell::ShellNoticeKindV1, text: &str) {
    announce(shell::ShellNoticeV1::new(kind, text, CLOCK.get().max(1)));
}

/// The bar shows a notice, and the messages keep it.
fn announce(notice: shell::ShellNoticeV1) {
    shell::record_shell_message(notice);
    NOTICES.set(NOTICES.get().pushed(notice));
}

/// Does what the native compositor does with an outcome, for the windows a
/// browser session has.
fn apply(outcome: shell::ShellOutcomeV1) {
    let (before, before_count) = terminal_windows();
    let mut ui = outcome.ui;
    if outcome.cfg != shell::shell_config() {
        let source = shell::ShellChangeSourceV1::Pointer;
        shell::apply_shell_config(outcome.cfg, source, CLOCK.get());
    }
    if let Some(open) = ui.palette
        && shell::shell_ui().palette.is_none()
    {
        let snap = last_snapshot();
        let open = open.with_windows(
            &outcome.cfg,
            &ui,
            &snap.windows[..usize::from(snap.window_count)],
        );
        ui.palette = Some(shell::with_shell_changes(|changes| {
            open.with_undo(
                &outcome.cfg,
                &ui,
                changes.undo_label(),
                changes.redo_label(),
            )
        }));
    }
    let terminal_ground = outcome.cfg.terminal_colors().ground;
    let lively = outcome.cfg.motion;
    // A window that closes comes apart where it stood.
    if let Some(id @ 2..=4) = outcome.close {
        let index = usize::from(id) - 1;
        if exists(index) {
            let stood = desktop_layout(&outcome.cfg).and_then(|layout| {
                window_rect(&layout, index).map(|rect| (asked_at(&layout), rect))
            });
            if ACTIVE.get() == index {
                focus(0);
            }
            PARKED.with_borrow_mut(|slots| slots[index] = None);
            if let Some(panes) = ui.panes
                && let Some(pane) = panes.pane_of(shell::ShellPaneV1::Window(id))
            {
                ui.panes = panes.without(pane);
            }
            if let Some((origin, rect)) = stood {
                browser_frame::begin_fx(
                    window_fx(false, index, rect, terminal_ground, origin),
                    lively,
                    ui.palette.is_some(),
                );
            }
        }
    }
    if let Some((tab, before)) = outcome.reorder {
        TAB_ORDER.set(shell::shell_tab_order_moved(&last_snapshot(), tab, before));
    }
    let mut opened = None;
    if outcome.open {
        opened = PARKED.with_borrow_mut(|slots| {
            let i = (1..slots.len()).find(|&i| i != ACTIVE.get() && slots[i].is_none())?;
            slots[i] = Some(Editor::default());
            Some(i)
        });
        match opened {
            Some(index) => {
                BEHIND.set(ACTIVE.get());
                focus(index);
            }
            None => notify(
                shell::ShellNoticeKindV1::Attention,
                "これ以上端末を開けません",
            ),
        }
    }
    match outcome.focus {
        Some(shell::ShellFocusV1::Terminal) => focus(0),
        Some(shell::ShellFocusV1::WindowId(id @ 2..=4)) => focus(usize::from(id) - 1),
        _ => {}
    }
    // In a split, what has the keyboard has a pane: a window that got it
    // from its tab takes the first pane.
    if let Some(panes) = ui.panes {
        let active = ACTIVE.get();
        let wanted = shell::ShellPaneV1::Window(active as u16 + 1);
        if active != 0 && !panes.has(wanted) {
            ui.panes = panes.showing(0, wanted).or(Some(panes));
        }
    }
    record_ui(ui);
    if let Some(index) = opened
        && let Some(layout) = desktop_layout(&outcome.cfg)
        && let Some(rect) = window_rect(&layout, index)
    {
        browser_frame::begin_fx(
            window_fx(true, index, rect, terminal_ground, asked_at(&layout)),
            lively,
            ui.palette.is_some(),
        );
    }
    let (after, after_count) = terminal_windows();
    for notice in
        shell::shell_window_notices(&before[..before_count], &after[..after_count], CLOCK.get())
    {
        announce(notice);
    }
    // Persistence and typed launcher commands go through the same worker
    // and version-checked StorageOS operation as an entered command.
    let command = match outcome.io {
        Some(shell::ShellIoV1::Save) => "shell save",
        Some(shell::ShellIoV1::Load) => "shell load",
        Some(shell::ShellIoV1::Undo) => "shell undo",
        Some(shell::ShellIoV1::Redo) => "shell redo",
        // The page starts its programs and opens its notes itself.
        Some(
            shell::ShellIoV1::Program(_)
            | shell::ShellIoV1::Fix(_)
            | shell::ShellIoV1::Again
            | shell::ShellIoV1::Update(_)
            | shell::ShellIoV1::Picture(_)
            | shell::ShellIoV1::ShutDown
            | shell::ShellIoV1::Restart,
        ) => "",
        None => outcome.run.as_ref().map_or("", |cmd| cmd.as_str()),
    };
    COMMAND.with_borrow_mut(|c| {
        c.clear();
        c.push_str(command);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_action_command_len() -> usize {
    COMMAND.with_borrow(String::len)
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_action_command_ptr() -> *const u8 {
    COMMAND.with_borrow(|s| s.as_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_active_terminal() -> usize {
    ACTIVE.get()
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_draft_len() -> usize {
    DESKTOP.with_borrow(|d| d.editor.draft.len())
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_draft_ptr() -> *const u8 {
    DESKTOP.with_borrow(|d| d.editor.draft.as_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn desktop_palette_open() -> bool {
    shell::shell_ui().palette.is_some()
}

/// The pointer is at (`x`, `y`), or outside the surface when negative.
/// Returns true when the next frame shows something else for it: what it
/// touches changed, or it carries something along.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_hover(x: i32, y: i32) -> bool {
    let moved = POINTER.replace((x, y)) != (x, y);
    let Some(layout) = desktop_layout(&shell::shell_config()) else {
        return false;
    };
    let mut snap = last_snapshot();
    snap.ui = shell::shell_ui();
    let hit = if x < 0 || y < 0 {
        shell::ShellHitV1::None
    } else {
        shell::shell_hit(&layout, &snap, x, y)
    };
    // The scrollbar is held: the terminal shows the lines at the pointer.
    if let (shell::ShellHitV1::Scroll, shell::ShellHitV1::ScrollTo(back)) = (snap.ui.pressed, hit) {
        with_editor_mut(0, |editor| editor.back = back);
    }
    let carrying = PRESS.get().is_some()
        && matches!(
            snap.ui.pressed,
            shell::ShellHitV1::Tab(_)
                | shell::ShellHitV1::Header(_)
                | shell::ShellHitV1::Divider(_)
                | shell::ShellHitV1::Scroll
        );
    if snap.ui.hover == hit {
        return carrying && moved;
    }
    snap.ui.hover = hit;
    record_ui(snap.ui) || (carrying && moved)
}

/// Consume a view change without replacing the desktop behind the browser's
/// spatial canvas. Keep every tab, split and editor owned by the same guest.
pub(super) fn record_ui(mut ui: shell::ShellUiV1) -> bool {
    let before = shell::shell_ui();
    if ui.view == shell::ShellViewV1::City {
        CITY_REQUEST.set(true);
        ui = before;
        // Save/discard already applied the accepted values. Never replay a
        // resolved prompt or its obsolete "kept" values on returning.
        if ui
            .settings
            .is_some_and(|s| s.leaving() == Some(shell::ShellViewV1::City))
        {
            ui.settings = None;
            ui = shell::shell_settings_opened(&shell::shell_config(), ui);
        }
        ui.palette = None;
        ui.pressed = shell::ShellHitV1::None;
        ui.hover = shell::ShellHitV1::None;
    }
    let ui = shell::shell_grip_moment(&before, ui, CLOCK.get(), shell::shell_config().motion);
    shell::set_shell_ui(ui)
}

/// Low bit is a one-shot open request. Bit 1 is the shell's motion setting.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_spatial_state() -> u32 {
    u32::from(CITY_REQUEST.replace(false)) | (u32::from(shell::shell_config().motion) << 1)
}

/// What the pointer shows where it is, as a place in `CursorArt::ALL`:
/// a hand over what can be carried and while carrying it, arrows over a
/// boundary between panes, a bar over a terminal's text.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_cursor_art() -> u32 {
    use cursor_art::CursorArt as Art;
    use shell::ShellHitV1 as Hit;
    let ui = shell::shell_ui();
    let Some(layout) = desktop_layout(&shell::shell_config()) else {
        return 0;
    };
    let across = |split: u8| {
        let stacked = layout
            .dividers
            .iter()
            .flatten()
            .any(|divider| divider.split == split && divider.stacked);
        if stacked {
            Art::ResizeNS
        } else {
            Art::ResizeEW
        }
    };
    let (x, y) = POINTER.get();
    let art = match (ui.pressed, ui.hover) {
        (Hit::Tab(_) | Hit::Header(_) | Hit::Scroll, _) => Art::Grabbing,
        (Hit::Divider(split), _) | (Hit::None, Hit::Divider(split)) => across(split),
        (Hit::None, Hit::Tab(_) | Hit::Header(_) | Hit::Scroll) => Art::Grab,
        (Hit::None, Hit::None)
            if ui.palette.is_none()
                && shown_terminals(&layout, None)
                    .iter()
                    .any(|(_, place)| match place {
                        Place::Card(_) => layout.terminal_cell_at(x, y).is_some(),
                        Place::Window { grid, .. } => grid.contains(x, y),
                    }) =>
        {
            Art::IBeam
        }
        _ => Art::Arrow,
    };
    Art::ALL.iter().position(|other| *other == art).unwrap_or(0) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_text_rect() -> *const i32 {
    thread_local! { static RECT: RefCell<[i32;4]>=const{RefCell::new([0;4])}; }
    let cfg = shell::shell_config();
    let rect = desktop_layout(&cfg)
        .and_then(|layout| active_grid(&layout))
        .unwrap_or(shell::ShellRect::EMPTY);
    RECT.with_borrow_mut(|r| {
        *r = [rect.x, rect.y, rect.w, rect.h];
        r.as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_spatial_visible(visible: bool) -> bool {
    CITY_VISIBLE.replace(visible) != visible
}

/// Use the guest's city viewport without changing the selected pane or
/// asking the terminal to surrender its draft to the browser renderer.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_spatial_rect() -> *const i32 {
    thread_local! { static RECT: RefCell<[i32;4]>=const{RefCell::new([0;4])}; }
    let rect = desktop_layout(&shell::shell_config())
        .map(|layout| {
            shell::shell_region_rect(
                &layout.with_view(shell::ShellViewV1::City),
                shell::SHELL_REGION_VIEW,
            )
        })
        .unwrap_or(shell::ShellRect::EMPTY);
    RECT.with_borrow_mut(|r| {
        *r = [rect.x, rect.y, rect.w, rect.h];
        r.as_ptr()
    })
}

/// The button went down at (`x`, `y`) at `now_ms` on the motion clock: the
/// part under it shows as pressed until `desktop_gesture` releases it, and
/// a wave spreads from there through the dots around it. A press outside
/// the surface (negative) lets go of whatever was pressed.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_press(x: i32, y: i32, now_ms: u64) -> bool {
    CLOCK.set(now_ms);
    POINTER.set((x, y));
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg) else {
        return false;
    };
    let mut snap = last_snapshot();
    snap.ui = shell::shell_ui();
    let hit = if x < 0 || y < 0 {
        shell::ShellHitV1::None
    } else {
        shell::shell_hit(&layout, &snap, x, y)
    };
    PRESS.set((hit != shell::ShellHitV1::None).then_some((x, y)));
    if cfg.motion
        && let Some(press) = shell::ShellPressV1::ripple(&layout, hit, x, y, now_ms)
    {
        snap.ui.ripple = Some(press);
    }
    // A card is picked up by its header and has no pressed look of its own.
    snap.ui.pressed = match hit {
        shell::ShellHitV1::Card(_) => shell::ShellHitV1::None,
        part => part,
    };
    record_ui(snap.ui);
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_gesture(generation: u64, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
    PRESS.set(None);
    POINTER.set((x1, y1));
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg) else {
        return false;
    };
    if generation != shell::shell_config_generation() {
        // The composition changed under the press: nothing stays pressed.
        let mut ui = shell::shell_ui();
        ui.pressed = shell::ShellHitV1::None;
        shell::set_shell_ui(ui);
        return false;
    }
    let mut snap = last_snapshot();
    snap.ui = shell::shell_ui();
    snap.ui.pressed = shell::shell_hit(&layout, &snap, x0, y0);
    let hit = shell::shell_hit(&layout, &snap, x1, y1);
    if let (shell::ShellHitV1::Scroll, shell::ShellHitV1::ScrollTo(back)) = (snap.ui.pressed, hit) {
        with_editor_mut(0, |editor| editor.back = back);
    }
    // A click on a terminal that is shown gives it the keyboard.
    let lands = |x: i32, y: i32| {
        shown_terminals(&layout, None)
            .into_iter()
            .find(|(_, place)| match place {
                Place::Card(_) => layout.main.contains(x, y),
                Place::Window { rect, .. } => rect.contains(x, y),
            })
            .map(|(index, _)| index)
    };
    if snap.ui.pressed == shell::ShellHitV1::None
        && hit == shell::ShellHitV1::None
        && snap.ui.palette.is_none()
        && let Some(index) = lands(x1, y1)
        && lands(x0, y0) == Some(index)
    {
        focus(index);
    }
    snap.ui.hover = hit;
    apply(shell::shell_release(cfg, snap.ui, hit));
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_palette_key(code: u32) -> bool {
    use shell::ShellPaletteKeyV1 as Key;
    let cfg = shell::shell_config();
    let ui = shell::shell_ui();
    if code == 0 {
        apply(shell::shell_palette_toggled(cfg, ui));
        return true;
    }
    if ui.palette.is_none() {
        return false;
    }
    let key = match code {
        8 => Key::Backspace,
        13 => Key::Enter,
        27 => Key::Esc,
        0x110000 => Key::Up,
        0x110001 => Key::Down,
        n => match char::from_u32(n).filter(|c| !c.is_control()) {
            Some(c) => Key::Char(c),
            None => return false,
        },
    };
    apply(shell::shell_palette_key(cfg, ui, key));
    true
}

/// A window the page shows over the desktop (a tool, a client's window)
/// arrives at, or leaves, the rectangle given in the shell's pixels: it
/// gathers from grains or comes apart like any window, in the look given
/// (`title_h`, and body, title band and border as 0xRRGGBB). The page shows
/// its window when the arrival has run its time (`desktop_window_fx_ms`).
/// False when nothing starts: motion is off, or another effect runs.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_window_fx(
    enter: bool,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    title_h: u32,
    body: u32,
    band: u32,
    border: u32,
    now_ms: u64,
) -> bool {
    CLOCK.set(now_ms);
    let cfg = shell::shell_config();
    let Some(layout) = desktop_layout(&cfg) else {
        return false;
    };
    let rgb = |v: u32| {
        let [_, r, g, b] = v.to_be_bytes();
        [r, g, b]
    };
    let rect = shell::ShellRect { x, y, w, h };
    let whole = shell::ShellRect {
        x: 0,
        y: 0,
        w: layout.w,
        h: layout.h,
    };
    if w < 24 || h < 24 || !whole.intersects(rect) {
        return false;
    }
    browser_frame::begin_fx(
        shell::ShellFxV1 {
            kind: if enter {
                shell::ShellFxKindV1::Enter
            } else {
                shell::ShellFxKindV1::Leave
            },
            window: PAGE_WINDOW,
            rect,
            origin: asked_at(&layout),
            title: "",
            look: shell::ShellFxLookV1 {
                title_h: title_h.min(96) as u8,
                title_bg: rgb(band),
                title_ink: rgb(band),
                border: rgb(border),
                body: Some(rgb(body)),
                buttons: None,
            },
            started_ms: now_ms,
            grains: cfg.motion,
        },
        cfg.motion,
        shell::shell_ui().palette.is_some(),
    )
}

/// How many panes the work area is split into; none while it is one.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_pane_count() -> usize {
    desktop_layout(&shell::shell_config()).map_or(0, |layout| layout.panes.iter().flatten().count())
}

/// Where the status bar leaves room for the page's launcher: the left edge
/// of that room in CSS pixels, or -1 when the bar keeps no such place and
/// the launcher stands in its middle.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_host_slot_x() -> i32 {
    desktop_layout(&shell::shell_config())
        .map(|layout| shell::shell_status_host_slot(&layout))
        .filter(|slot| !slot.is_empty())
        .map_or(-1, |slot| slot.x)
}

/// How long a window takes to arrive (`enter`) or to leave, in milliseconds.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_window_fx_ms(enter: bool) -> u32 {
    shell::shell_fx_duration_ms(
        enter,
        shell::shell_config().motion && browser_frame::lively(),
    ) as u32
}
