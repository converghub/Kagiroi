//! The menu a press of the right button opens, as it stands on the screen.
//! What it lists and how it looks are `ui::shell::menu`'s; this is the part
//! that touches the running system.
//!
//! While a menu is open it has every press and the keys: a press beside it
//! closes it and does nothing else, as does Esc. The list of windows Alt+Tab
//! shows is drawn the same way; it has neither, and goes with the next key
//! or by itself.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{self, CARRY_MENU, CARRY_SWITCHER, set_carry_piece};
use crate::ui::runtime::{self as ui_runtime, UiInput};
use crate::ui::shell::{
    self, ShellMenuAboutV1, ShellMenuDoV1, ShellMenuTargetV1, ShellMenuV1, shell_menu,
};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicU64, Ordering};

struct Open {
    menu: ShellMenuV1,
    /// The top left of its image on the screen.
    at: (i32, i32),
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);

/// When the list Alt+Tab shows goes away; 0 while it is not shown.
static SWITCHER_UNTIL: AtomicU64 = AtomicU64::new(0);
/// How long it shows when nothing else is pressed.
const SWITCHER_MS: u64 = 900;

/// Shows the windows Alt+Tab goes through, with the one that has the
/// keyboard now (`chosen`, the desktop's id for the first terminal).
pub fn show_switcher(chosen: u16) {
    let Some((w, h)) = crate::drivers::framebuffer::fb_size() else {
        return;
    };
    let snap = crate::ui::shell_feed::snapshot();
    let listed = &snap.windows[..(snap.window_count as usize).min(snap.windows.len())];
    let others = snap.tab_order.iter().filter_map(|id| {
        let window = listed.iter().find(|window| window.id == *id)?;
        Some((Some(window.id), window.title))
    });
    let first = core::iter::once((None, shell::SHELL_TERMINAL_TITLE));
    let chosen = (chosen != compositor::DESKTOP_WINDOW).then_some(chosen);
    let menu = shell::shell_switcher(first.chain(others), chosen);
    let cfg = shell::shell_config();
    let at = menu.centered(&cfg.theme, (w as i32, h as i32));
    let image = menu.image(cfg.theme, cfg.accent());
    set_carry_piece(CARRY_SWITCHER, Some(at), Some(image));
    let until = crate::orchestrator::monotonic_ms().saturating_add(SWITCHER_MS);
    SWITCHER_UNTIL.store(until.max(1), Ordering::Relaxed);
}

/// Takes the list away.
fn hide_switcher() {
    if SWITCHER_UNTIL.swap(0, Ordering::Relaxed) != 0 {
        set_carry_piece(CARRY_SWITCHER, None, None);
    }
}

/// When the list goes away by itself, while it is shown.
pub fn switcher_deadline() -> Option<u64> {
    let until = SWITCHER_UNTIL.load(Ordering::Relaxed);
    (until != 0).then_some(until)
}

/// Takes the list away when its time is over. Called once per shell step.
pub fn tick(now_ms: u64) {
    if switcher_deadline().is_some_and(|until| now_ms >= until) {
        hide_switcher();
    }
}

/// True while the menu or the list lies over the windows.
pub fn anything_shown() -> bool {
    is_open() || switcher_deadline().is_some()
}

pub fn is_open() -> bool {
    OPEN.lock().is_some()
}

/// True when (`x`, `y`) is on the open menu.
pub fn covers(x: i32, y: i32) -> bool {
    let th = shell::shell_config().theme;
    OPEN.lock()
        .as_ref()
        .is_some_and(|open| open.menu.hit(&th, x - open.at.0, y - open.at.1).is_some())
}

/// What a press of the right button at (`x`, `y`) is on, when it has a menu.
fn target_at(x: i32, y: i32) -> Option<ShellMenuTargetV1> {
    use shell::ShellHitV1 as Hit;
    let id = compositor::topmost_at(x, y)?;
    if id != compositor::DESKTOP_WINDOW {
        // A client's own windows have menus of their own.
        if !compositor::window_has_server_chrome(id) {
            return None;
        }
        return Some(if crate::ui::terminal::window_grid_at(id, x, y) {
            ShellMenuTargetV1::Terminal(Some(id))
        } else {
            ShellMenuTargetV1::Tab(Some(id))
        });
    }
    match crate::ui::window::shell_part_at(x, y) {
        Hit::Tab(tab) | Hit::WindowCard(tab) => Some(ShellMenuTargetV1::Tab(tab)),
        Hit::TabClose(id) => Some(ShellMenuTargetV1::Tab(Some(id))),
        Hit::Header(kind) | Hit::Card(kind) | Hit::Hide(kind) => {
            Some(ShellMenuTargetV1::Panel(kind))
        }
        Hit::None if crate::ui::terminal::primary_grid_at(x, y) => {
            Some(ShellMenuTargetV1::Terminal(None))
        }
        _ => None,
    }
}

/// Opens the menu of what lies at (`x`, `y`).
pub fn open(x: i32, y: i32) {
    close();
    if crate::ui::shell_palette::is_open() {
        return;
    }
    let (Some(target), Some((w, h))) = (target_at(x, y), crate::drivers::framebuffer::fb_size())
    else {
        return;
    };
    let window = match target {
        ShellMenuTargetV1::Tab(id) | ShellMenuTargetV1::Terminal(id) => id,
        ShellMenuTargetV1::Panel(_) => None,
    };
    let ui = shell::shell_ui();
    let about = ShellMenuAboutV1 {
        selected: crate::ui::terminal::anything_selected(),
        clipboard: !crate::ui::clipboard::is_empty(),
        paned: ui.panes.is_some(),
        tiled: window.is_some_and(compositor::is_maximized),
        minimized: window.is_some_and(compositor::window_minimized),
        editing: ui.edit,
        focused: window.is_some() && compositor::focused_id() == window,
    };
    let menu = shell_menu(target, about);
    let th = shell::shell_config().theme;
    let at = menu.place(&th, (x, y), (w as i32, h as i32));
    show(Open { menu, at });
}

fn show(open: Open) {
    let cfg = shell::shell_config();
    let image = open.menu.image(cfg.theme, cfg.accent());
    set_carry_piece(CARRY_MENU, Some(open.at), Some(image));
    *OPEN.lock() = Some(open);
}

pub fn close() {
    if OPEN.lock().take().is_some() {
        set_carry_piece(CARRY_MENU, None, None);
    }
}

/// The pointer is at (`x`, `y`): the entry there is the one that would be
/// chosen.
pub fn hover(x: i32, y: i32) {
    let th = shell::shell_config().theme;
    let changed = {
        let mut guard = OPEN.lock();
        let Some(open) = guard.as_mut() else {
            return;
        };
        let Some(at) = open.menu.hit(&th, x - open.at.0, y - open.at.1) else {
            return;
        };
        let at = at.filter(|at| open.menu.does(*at).is_some());
        if at.is_none() || open.menu.chosen == at {
            return;
        }
        open.menu.chosen = at;
        Open {
            menu: open.menu,
            at: open.at,
        }
    };
    show(changed);
}

/// The left button changed at (`x`, `y`) while the menu is open: a press
/// beside it closes it, a release on an entry chooses that.
pub fn button(x: i32, y: i32, down: bool) {
    let th = shell::shell_config().theme;
    let on = {
        let guard = OPEN.lock();
        let Some(open) = guard.as_ref() else {
            return;
        };
        open.menu
            .hit(&th, x - open.at.0, y - open.at.1)
            .map(|at| at.and_then(|at| open.menu.does(at)))
    };
    match (on, down) {
        (None, true) => close(),
        (Some(Some(does)), false) => choose(does),
        _ => {}
    }
}

/// A key while the menu is open; false when none is.
pub fn key(event: &KeyEvent) -> bool {
    // Whatever is done next, the list has been seen.
    if !matches!(event, KeyEvent::AltTab) {
        hide_switcher();
    }
    let Some(menu) = OPEN.lock().as_ref().map(|open| open.menu) else {
        return false;
    };
    let moved = match event {
        KeyEvent::Up | KeyEvent::CtrlUp => menu.moved(-1),
        KeyEvent::Down | KeyEvent::CtrlDown | KeyEvent::Tab => menu.moved(1),
        KeyEvent::Enter => {
            if let Some(does) = menu.chosen.and_then(|at| menu.does(at)) {
                choose(does);
            }
            return true;
        }
        // Any other key puts the menu away and means what it always does,
        // except Esc, which did just that.
        other => {
            close();
            return matches!(other, KeyEvent::Esc);
        }
    };
    let at = OPEN.lock().as_ref().map(|open| open.at);
    if let Some(at) = at {
        show(Open { menu: moved, at });
    }
    true
}

fn choose(does: ShellMenuDoV1) {
    close();
    match does {
        // The terminal copies and pastes by its keys: the one that was
        // pressed has the keyboard.
        ShellMenuDoV1::Copy => ui_runtime::record_input(UiInput::Key(KeyEvent::CtrlC)),
        ShellMenuDoV1::Paste => ui_runtime::record_input(UiInput::Key(KeyEvent::CtrlV)),
        ShellMenuDoV1::Show(id) => crate::ui::shell_palette::pick(id),
        ShellMenuDoV1::Act(action) => crate::ui::shell_palette::act(action),
    }
}
