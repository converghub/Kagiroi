//! The menu a press of the right button opens, as it stands on the screen.
//! What it lists and how it looks are `ui::shell::menu`'s; this is the part
//! that touches the running system.
//!
//! While a menu is open it has every press and the keys: a press beside it
//! closes it and does nothing else, as does Esc.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{self, CARRY_MENU, set_carry_piece};
use crate::ui::runtime::{self as ui_runtime, UiInput};
use crate::ui::shell::{
    self, ShellMenuAboutV1, ShellMenuDoV1, ShellMenuTargetV1, ShellMenuV1, shell_menu,
};
use crate::util::sync::Mutex;

struct Open {
    menu: ShellMenuV1,
    /// The top left of its image on the screen.
    at: (i32, i32),
    /// Where the pointer was when it last chose: one that rests leaves the
    /// choice to the keys.
    pointer: Option<(i32, i32)>,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);

pub fn is_open() -> bool {
    OPEN.lock().is_some()
}

/// True when (`x`, `y`) is on the open menu.
pub fn covers(x: i32, y: i32) -> bool {
    let th = shell::shell_look();
    OPEN.lock()
        .as_ref()
        .is_some_and(|open| open.menu.hit(&th, x - open.at.0, y - open.at.1).is_some())
}

/// What a press of the right button at (`x`, `y`) is on, when it has a menu.
fn target_at(x: i32, y: i32) -> Option<ShellMenuTargetV1> {
    use shell::ShellHitV1;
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
    let hit = crate::ui::window::shell_part_at(x, y);
    let on_terminal = hit == ShellHitV1::None && crate::ui::terminal::primary_grid_at(x, y);
    shell::shell_menu_target(hit, &shell::shell_ui(), on_terminal)
}

/// Opens the menu of what lies at (`x`, `y`).
pub fn open(x: i32, y: i32) {
    close();
    if crate::ui::shell_palette::is_open() {
        return;
    }
    // The window of the files has menus of its own.
    if compositor::topmost_at(x, y) == Some(compositor::FILES_WINDOW)
        && crate::ui::files::menu(x, y)
    {
        return;
    }
    let (Some(target), Some((w, h))) = (target_at(x, y), crate::drivers::framebuffer::fb_size())
    else {
        return;
    };
    let window = match target {
        ShellMenuTargetV1::Tab(id) | ShellMenuTargetV1::Terminal(id) => id,
        ShellMenuTargetV1::Panel(_) | ShellMenuTargetV1::Sea => None,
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
        dock: shell::shell_config().dock,
    };
    let menu = shell_menu(target, about);
    let th = shell::shell_look();
    let at = menu.place(&th, (x, y), (w as i32, h as i32));
    show(Open {
        menu,
        at,
        pointer: Some((x, y)),
    });
}

/// Opens `menu` beside a sign of a dock at `place`, whose near side is at
/// `spot`.
pub fn open_by(menu: ShellMenuV1, spot: (i32, i32), place: shell::ShellDockPlaceV1) {
    close();
    if let Some((w, h)) = crate::drivers::framebuffer::fb_size() {
        let th = shell::shell_look();
        let at = menu.place_by(&th, spot, place, (w as i32, h as i32));
        show(Open {
            menu,
            at,
            pointer: None,
        });
    }
}

fn show(open: Open) {
    let cfg = shell::shell_config();
    let image = open.menu.image(shell::shell_look(), cfg.accent());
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
    let th = shell::shell_look();
    let changed = {
        let mut guard = OPEN.lock();
        let Some(open) = guard.as_mut() else {
            return;
        };
        if open.pointer.replace((x, y)) == Some((x, y)) {
            return;
        }
        let Some(at) = open.menu.hit(&th, x - open.at.0, y - open.at.1) else {
            return;
        };
        let at = at.filter(|at| open.menu.does(*at).is_some());
        if at.is_none() || open.menu.chosen == at {
            return;
        }
        open.menu.chosen = at;
        Open { ..*open }
    };
    show(changed);
}

/// The left button changed at (`x`, `y`) while the menu is open: a press
/// beside it closes it, a release on an entry chooses that.
pub fn button(x: i32, y: i32, down: bool) {
    let th = shell::shell_look();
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
    let there = OPEN.lock().as_ref().map(|open| (open.at, open.pointer));
    if let Some((at, pointer)) = there {
        show(Open {
            menu: moved,
            at,
            pointer,
        });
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
        ShellMenuDoV1::Dock(pick) => crate::ui::shell_dock::pick(pick),
    }
}
