//! Windows from the keyboard: moving, sizing and placing the one that has
//! it, and closing it. The decisions are `ui::window::arrange`'s; this is
//! the part that touches the windows.
//!
//! F6 begins with the focused window, the palette and the menus of the tabs
//! and title bars with any. From then on the keys are this mode's until
//! Enter keeps the window where it is shown, Esc puts it back, or the window
//! or the keyboard goes elsewhere. A size is shown as a preview and
//! committed once. Clients draw at the old size under the proposed outline.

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
                "矢印で窓を動かします。Tab で大きさ・T タイル・M しまう・X 閉じる・Enter 決める・Esc 戻す"
            }
            Mode::Size => {
                "矢印で大きさを変えます。Tab で動かす・T タイル・M しまう・X 閉じる・Enter 決める・Esc 戻す"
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

/// The client keeps its own buffer until it answers a single configure.
/// Tab only changes mode, so Esc can still withdraw the whole proposal.
fn commit(state: &Arranging) {
    clear_outline();
    let id = state.window;
    commit_server(id);
    let Some(frame) = state.client_preview() else {
        return;
    };
    if compositor::window_has_server_chrome(id)
        || compositor::is_tile(id)
        || compositor::focused_id() != Some(id)
        || compositor::window_minimized(id)
    {
        return;
    }
    let Some(need) = compositor::client_resize_pages(id, frame) else {
        return;
    };
    if crate::runtime::launch_report::resource_facts()
        .is_some_and(|facts| facts.user_pages_free < need)
    {
        notify(
            ShellNoticeKindV1::Attention,
            "空きメモリが足りないため、窓の大きさを変えられません。ほかの窓を閉じてください",
        );
        return;
    }
    if matches!(
        crate::runtime::tasks::wayland_request_toplevel_resize(id, frame.w, frame.h),
        crate::runtime::tasks::WaylandResizeOutcome::Requested
    ) {
        place_client(id, frame);
    } else {
        notify(ShellNoticeKindV1::Info, "窓の大きさを変更できませんでした");
    }
}

/// Also called when a client retires. Focus can change from within the
/// Wayland runtime, so drop a stale preview without calling back into it.
pub(crate) fn focus_changed(next: Option<u16>) {
    let cancelled = ARRANGING.lock().take_if(|state| Some(state.window) != next);
    if let Some(state) = cancelled {
        clear_outline();
        compositor::set_resize_preview(state.window, None);
    }
}

fn clear_outline() {
    compositor::set_carry_piece(compositor::CARRY_RESIZE, None, None);
}

fn commit_server(id: u16) {
    if let Some(frame) = compositor::resize_preview_rect(id) {
        if compositor::get_window_rect(id) != Some(frame) {
            let _ = compositor::set_window_rect(id, frame);
        }
        compositor::set_resize_preview(id, None);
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
        focus_changed(None);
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
        KeyEvent::AltF4 => {
            focus_changed(None);
            return false;
        }
        // Another command of the desktop: what was arranged stays.
        KeyEvent::AltTab | KeyEvent::AltShiftTab | KeyEvent::AltDigit(_) | KeyEvent::CtrlP => {
            end();
            return false;
        }
        _ => return true,
    };
    let tile = compositor::is_tile(id);
    let bounds = compositor::desktop_work_area().unwrap_or(state.start);
    let step = state.key(key, tile, bounds);
    *ARRANGING.lock() = Some(state);
    match step {
        Step::Show(rect) => show(&state, rect),
        Step::Put(side) => put(id, side),
        Step::Share(side, by) => share(id, side, by),
        Step::Switched(mode) => {
            commit_server(id);
            say(mode);
        }
        Step::Tile => {
            clear_outline();
            commit_server(id);
            let _ = compositor::set_window_tiled(id, !tile);
            let client = !compositor::window_has_server_chrome(id);
            if let Some(now) = compositor::get_window_rect(id)
                && let Some(state) = ARRANGING.lock().as_mut()
            {
                if client {
                    // Tiling has its own size negotiation.
                    state.start = now;
                }
                state.now = now;
            }
            crate::ui::shell_feed::request_refresh();
        }
        Step::Minimize => {
            focus_changed(None);
            let _ = compositor::minimize_window(id);
        }
        Step::Close => {
            focus_changed(None);
            crate::ui::shell_palette::close_window(id);
        }
        Step::Keep => end(),
        Step::Back => {
            focus_changed(None);
            if !tile && compositor::get_window_rect(id) != Some(state.start) {
                if compositor::window_has_server_chrome(id) {
                    let _ = compositor::set_window_rect(id, state.start);
                } else {
                    let _ = compositor::set_window_pos(id, state.start.x, state.start.y);
                }
            }
        }
        Step::Nothing => {}
    }
    true
}

fn place_client(id: u16, frame: Rect) {
    if compositor::get_window_rect(id).is_some_and(|r| (r.x, r.y) != (frame.x, frame.y)) {
        let _ = compositor::set_window_pos(id, frame.x, frame.y);
    }
}

/// Move the window or the size outline being arranged.
fn show(state: &Arranging, rect: Rect) {
    let id = state.window;
    if compositor::window_has_server_chrome(id) {
        if state.mode == Mode::Move {
            let _ = compositor::set_window_pos(id, rect.x, rect.y);
        } else {
            compositor::set_resize_preview(id, Some(rect));
        }
        return;
    }
    // The visible part of a client-drawn window is defined by its last
    // committed buffer. Show the proposed edges as a small nine-slice.
    // While shrinking, only the proposed rectangle might fit where it
    // was moved. Leave the real window in bounds if the resize is denied.
    let Some(frame) = state.client_preview() else {
        clear_outline();
        place_client(id, rect);
        return;
    };
    if let Some(layout) = crate::ui::window::shell_shown_layout()
        && let Some(image) = shell::render_carry_zone(&layout, frame.w, frame.h)
    {
        compositor::set_carry_piece(
            compositor::CARRY_RESIZE,
            Some((frame.x, frame.y)),
            Some(image),
        );
    } else {
        clear_outline();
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
