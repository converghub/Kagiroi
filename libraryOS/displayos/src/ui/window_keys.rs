//! Windows from the keyboard: moving, sizing and placing the one that has
//! it, and closing it. The decisions are `ui::window::arrange`'s; this is
//! the part that touches the windows.
//!
//! F6 begins with the focused window, the palette and the menus of the tabs
//! and title bars with any. From then on the keys are this mode's until
//! Enter keeps the window where it is shown, Esc puts it back, or the window
//! or the keyboard goes elsewhere. A size is shown as the pointer shows it
//! (`set_resize_preview`) and committed once.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor;
use crate::ui::shell::{self, ShellNoticeKindV1, ShellPaneV1, ShellSplitSideV1};
use crate::ui::shell_feed::notify;
use crate::ui::window::arrange::{ArrangeKey, Arranging, Mode, Side, Step};
use crate::ui::window::geometry::Rect;
use crate::util::sync::Mutex;

static ARRANGING: Mutex<Option<Arranging>> = Mutex::new(None);

/// Whether a window is being arranged: the keys are this mode's.
pub fn is_active() -> bool {
    ARRANGING.lock().is_some()
}

/// Begins to arrange the window that has the keyboard.
pub fn begin_focused() {
    match compositor::focused_id() {
        Some(id) if compositor::can_arrange(id) => begin(id),
        _ => notify(
            ShellNoticeKindV1::Info,
            "端末は作業域にとどまります。先に窓を選んでください（Alt+Tab）",
        ),
    }
}

/// Begins to arrange window `id`: it comes to the front with the keyboard.
pub fn begin(id: u16) {
    end();
    if !compositor::can_arrange(id) {
        return;
    }
    crate::ui::shell_palette::pick(id);
    let Some(rect) = compositor::get_window_rect(id) else {
        return;
    };
    *ARRANGING.lock() = Some(Arranging::new(id, rect));
    say(Mode::Move);
}

fn say(mode: Mode) {
    notify(
        ShellNoticeKindV1::Info,
        match mode {
            Mode::Move => {
                "矢印で動かす・Tab で大きさ・T タイル・M しまう・X 閉じる・Enter 決める・Esc 戻す"
            }
            Mode::Size => {
                "矢印で大きさ・Tab で動かす・T タイル・M しまう・X 閉じる・Enter 決める・Esc 戻す"
            }
        },
    );
}

/// Ends the arranging under way, keeping the window as it is shown.
fn end() {
    let ended = ARRANGING.lock().take();
    if let Some(state) = ended {
        commit(&state);
    }
}

/// What a resize shows becomes the window's own size.
fn commit(state: &Arranging) {
    if let Some(frame) = compositor::resize_preview_rect(state.window) {
        if compositor::get_window_rect(state.window) != Some(frame) {
            let _ = compositor::set_window_rect(state.window, frame);
        }
        compositor::set_resize_preview(state.window, None);
    }
}

/// A key while a window is arranged; false when none is and the key is not
/// the one that begins.
pub fn key(event: &KeyEvent) -> bool {
    let Some(mut state) = *ARRANGING.lock() else {
        if matches!(event, KeyEvent::F6) && shell::shell_ui().palette.is_none() {
            begin_focused();
            return true;
        }
        return false;
    };
    let id = state.window;
    if !compositor::window_open(id)
        || compositor::window_minimized(id)
        || compositor::focused_id() != Some(id)
    {
        // It went, or the keyboard did: the key is someone else's.
        end();
        return false;
    }
    let key = match event {
        KeyEvent::Left => ArrangeKey::Left,
        KeyEvent::Right => ArrangeKey::Right,
        KeyEvent::Up | KeyEvent::CtrlUp => ArrangeKey::Up,
        KeyEvent::Down | KeyEvent::CtrlDown => ArrangeKey::Down,
        KeyEvent::Tab => ArrangeKey::Tab,
        KeyEvent::Enter | KeyEvent::F6 => ArrangeKey::Enter,
        KeyEvent::Esc | KeyEvent::CtrlC => ArrangeKey::Esc,
        KeyEvent::Char(ch) => ArrangeKey::Char(*ch),
        // Another command of the desktop: what was arranged stays.
        KeyEvent::AltTab | KeyEvent::AltDigit(_) | KeyEvent::AltF4 | KeyEvent::CtrlP => {
            end();
            return false;
        }
        _ => return true,
    };
    let tile = compositor::is_tile(id);
    let bounds = compositor::desktop_work_area().unwrap_or(state.start);
    let before = state;
    let step = state.key(key, tile, bounds);
    *ARRANGING.lock() = Some(state);
    match step {
        Step::Show(rect) => show(&before, rect),
        Step::Put(side) => put(id, side),
        Step::Share(side, by) => share(id, side, by),
        Step::Switched(mode) => {
            commit(&before);
            say(mode);
        }
        Step::Tile => {
            commit(&before);
            let _ = compositor::set_window_tiled(id, !tile);
            let now = compositor::get_window_rect(id).unwrap_or(state.now);
            if let Some(state) = ARRANGING.lock().as_mut() {
                state.now = now;
            }
            crate::ui::shell_feed::request_refresh();
        }
        Step::Minimize => {
            end();
            let _ = compositor::minimize_window(id);
        }
        Step::Close => {
            end();
            crate::ui::shell_palette::close_window(id);
        }
        Step::Keep => end(),
        Step::Back => {
            *ARRANGING.lock() = None;
            compositor::set_resize_preview(id, None);
            if !tile && compositor::get_window_rect(id) != Some(state.start) {
                let _ = compositor::set_window_rect(id, state.start);
            }
        }
        Step::Nothing => {}
    }
    true
}

/// Shows the arranged window at `rect`: moved at once, sized as a preview.
fn show(before: &Arranging, rect: Rect) {
    let id = before.window;
    match before.mode {
        Mode::Move => {
            let _ = compositor::set_window_pos(id, rect.x, rect.y);
        }
        Mode::Size => {
            if compositor::window_has_server_chrome(id) {
                compositor::set_resize_preview(id, Some(rect));
            } else {
                // A client draws itself: it is asked for the size.
                let _ = crate::runtime::tasks::wayland_request_toplevel_resize(id, rect.w, rect.h);
            }
        }
    }
}

/// Puts a tile on a side of the work area, beside what is there.
fn put(id: u16, side: Side) {
    let side = match side {
        Side::Left => ShellSplitSideV1::Left,
        Side::Right => ShellSplitSideV1::Right,
        Side::Top => ShellSplitSideV1::Top,
        Side::Bottom => ShellSplitSideV1::Bottom,
    };
    crate::ui::shell_palette::act(shell::ShellActionV1::Split(id, side));
}

/// Moves the boundary of the split tile `id` is a part of: right and down
/// give the first part more room.
fn share(id: u16, side: Side, by: i16) {
    let ui = shell::shell_ui();
    let stacked = matches!(side, Side::Top | Side::Bottom);
    let moved = ui
        .panes
        .and_then(|panes| panes.with_share_moved(ShellPaneV1::Window(id), stacked, by))
        .filter(|panes| crate::ui::window::shell_panes_fit(*panes));
    match moved {
        Some(panes) => {
            let mut next = ui;
            next.panes = Some(panes);
            crate::ui::shell_palette::settle(ui, next, false);
        }
        None => notify(
            ShellNoticeKindV1::Info,
            "その向きに動かせる境目がありません。Tab の後に矢印で作業域を分けます",
        ),
    }
}
