//! Client panels: a Wayland client whose `xdg_toplevel` app_id starts with
//! `kagiroi.panel.` is not a floating window but a panel of the side column.
//!
//! - Its window opens in a card the shell draws under the composition's
//!   panels (`ShellLayoutV1::with_dock`), and takes no focus when it opens:
//!   the terminal keeps the keyboard.
//! - When its client goes, DisplayOS keeps the window and the last picture it
//!   showed (copied, dimmed), and the card says the panel has stopped. This is
//!   the picture the client drew, not a stand-in, and nothing in it moves.
//! - A new client with the same app_id takes the panel over: its window opens
//!   where the held one stands, and once its first frame is on screen the held
//!   window goes. Input then goes to the new client's window. Nobody coming
//!   within `panel_book::HOLD_LIMIT_MS` closes the panel and says so.
//! - When the shell moves the cards (a panel above grows, a card above
//!   closes), the windows follow them (`follow_layout`).
//!
//! No Wayland extension: the app_id is the only mark. The rules are in
//! `panel_book`; this module ties them to the compositor and the shell. Every
//! transition is a `kagiroi.display.panel_dock.v1` line on the serial log
//! (diagnostic only).

use super::panel_book::PANEL_APP_ID_PREFIX;
pub use super::panel_book::is_panel_app_id;
use super::panel_book::{Held, Opened, PanelBook};
use crate::ui::shell::{SHELL_DOCK_SLOTS, ShellDockRequestV1, ShellNameV1};
use crate::ui::window::ownership::WindowLease;
use crate::util::sync::Mutex;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// The window a gone client left, and the picture it keeps showing.
pub struct HeldPanel {
    pub client: u32,
    pub object: u32,
    pub lease: WindowLease,
    /// What the window shows while held; it must outlive the window's
    /// reference to it, so drop it only after the window is retired.
    pub frame: Box<[u32]>,
}

static BOOK: Mutex<PanelBook<ShellNameV1, HeldPanel, SHELL_DOCK_SLOTS>> =
    Mutex::new(PanelBook::new());
/// Windows of docked panels that went: the one a gone client left when a
/// successor took the panel, and a closed panel's, which goes with its card.
/// Neither is a window closing, so the shell plays no leaving effect.
static HANDED_OVER: Mutex<heapless::Vec<u16, 4>> = Mutex::new(heapless::Vec::new());
/// Panels that closed (no successor in time), still showing until the shell
/// has drawn the column without their cards, so that the card and the
/// picture go in the same frame. With the time they closed.
static CLOSING: Mutex<Vec<(HeldPanel, u64)>> = Mutex::new(Vec::new());
/// How long a closed panel waits for the shell to drop its card at most.
const CLOSE_WAIT_MS: u64 = 1_000;

fn quietly_gone(window: u16) {
    let mut gone = HANDED_OVER.lock();
    if gone.is_full() {
        gone.remove(0);
    }
    let _ = gone.push(window);
}

/// True when the shell should play no arrival (`came`) or leaving effect
/// for window `id`: a docked panel's window comes in place, and the window
/// it replaces goes without closing anything. The arrival effect would veil
/// the new window, and the panel would show nothing while it runs.
pub fn quiet_window(id: u16, came: bool) -> bool {
    if came {
        return is_docked_window(id);
    }
    let mut gone = HANDED_OVER.lock();
    match gone.iter().position(|&g| g == id) {
        Some(i) => {
            gone.remove(i);
            true
        }
        None => false,
    }
}

fn title_of(title: &str, app_id: &str) -> ShellNameV1 {
    let text = if title.is_empty() {
        app_id.get(PANEL_APP_ID_PREFIX.len()..).unwrap_or(app_id)
    } else {
        title
    };
    // A card title holds a few words; cut at a character boundary.
    let mut end = text.len().min(24);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    ShellNameV1::titled(text[..end].trim()).unwrap_or(ShellNameV1::EMPTY)
}

/// True when window `id` shows a docked panel: the live client's window or
/// the one a gone client left. The shell does not list these as windows (no
/// tab, no row in the windows panel, no "Window opened/closed" when the panel
/// changes hands); the dock announces a panel once when it opens and once
/// when it closes.
pub fn is_docked_window(id: u16) -> bool {
    let docked = BOOK
        .lock()
        .placements()
        .any(|(_, live, held)| live == Some(id) || held.is_some_and(|h| h.what.lease.id() == id));
    docked || CLOSING.lock().iter().any(|(held, _)| held.lease.id() == id)
}

fn announce(what: &str, title: ShellNameV1, kind: crate::ui::shell::ShellNoticeKindV1) {
    use core::fmt::Write;
    let mut text = heapless::String::<64>::new();
    let _ = write!(text, "{what}: {}", title.as_str());
    crate::ui::shell_feed::notify(kind, text.as_str());
}

/// What the shell's layout docks, in the order the panels came.
pub fn requests() -> heapless::Vec<ShellDockRequestV1, SHELL_DOCK_SLOTS> {
    BOOK.lock()
        .docked()
        .map(|d| ShellDockRequestV1 {
            title: d.title,
            body_h: d.body_h,
            held: d.held,
        })
        .collect()
}

/// The dock's card body for the `index`th panel in screen coordinates, from
/// the layout the shell shows now with the dock as it stands. The shell's
/// surface is the content of its window, below the window's title band, so
/// the origin is the content's (`shell_layout_on_screen`), not the window's.
fn body_on_screen(index: usize) -> Option<super::geometry::Rect> {
    let (shown, x, y) = crate::ui::compositor::shell_layout_on_screen()?;
    let layout = shown.with_dock(&requests());
    let card = layout.dock.get(index).copied().flatten()?.rect;
    let body = layout.dock_body(card);
    Some(super::geometry::Rect {
        x: x + body.x,
        y: y + body.y,
        w: body.w,
        h: body.h,
    })
}

/// Where a panel client's window opens: where the window a gone client of
/// the same app_id stands, or in a new card's body. `None` when the column
/// has no room; the window then opens as any other.
pub fn place(app_id: &str, title: &str, body_h: i32, now_ms: u64) -> Option<super::geometry::Rect> {
    let (opened, index, held_window, new) = {
        let mut book = BOOK.lock();
        let new = book.index(app_id).is_none();
        let opened = book.open(app_id, title_of(title, app_id), body_h);
        let held_window = book.held(app_id).map(|h| h.what.lease.id());
        (opened, book.index(app_id), held_window, new)
    };
    let at = match opened {
        Opened::Refused => return None,
        Opened::Held => held_window.and_then(crate::ui::compositor::get_window_rect),
        Opened::Card => {
            let body = index.and_then(body_on_screen);
            if body.is_none() {
                // No room in the column: the window opens as any other.
                BOOK.lock().forget(app_id);
            } else if new {
                announce(
                    "パネルを開きました",
                    title_of(title, app_id),
                    crate::ui::shell::ShellNoticeKindV1::Info,
                );
            }
            crate::ui::shell_feed::request_refresh();
            body
        }
    };
    log(
        "placed",
        app_id,
        now_ms,
        at.map(|b| (b.x, b.y)),
        held_window,
    );
    at
}

/// The live client of a panel shows its picture in `window` (every frame;
/// cheap).
pub fn shown(app_id: &str, window: u16) {
    BOOK.lock().set_window(app_id, window);
}

/// Keeps every docked window in its card's body when the shell's layout
/// moves the cards (a panel above grows, a card above closes). Called from
/// the Wayland runtime's tick; does nothing while no panel is docked.
pub fn follow_layout(now_ms: u64) {
    let targets: heapless::Vec<(usize, u16), SHELL_DOCK_SLOTS> = BOOK
        .lock()
        .placements()
        .filter_map(|(i, live, held)| Some((i, held.map(|h| h.what.lease.id()).or(live)?)))
        .collect();
    if targets.is_empty() {
        return;
    }
    for (index, window) in targets {
        let Some(body) = body_on_screen(index) else {
            continue;
        };
        let at = (body.x, body.y);
        let Some(now) = crate::ui::compositor::get_window_rect(window) else {
            continue;
        };
        if (now.x, now.y) != at && crate::ui::compositor::set_window_pos(window, at.0, at.1) {
            log("moved", "", now_ms, Some(at), Some(window));
        }
    }
}

/// The client of a panel is gone: keep its window with its last picture.
/// False when there is nothing to keep (no picture, or not a docked panel);
/// the caller then retires the window as usual.
pub fn hold(app_id: &str, client: u32, object: u32, lease: WindowLease, now_ms: u64) -> bool {
    {
        let book = BOOK.lock();
        if book.index(app_id).is_none() || book.held(app_id).is_some() {
            return false;
        }
    }
    let Some(frame) = crate::ui::compositor::freeze_wayland_window(lease) else {
        return false;
    };
    let kept = HeldPanel {
        client,
        object,
        lease,
        frame,
    };
    if let Err(kept) = BOOK.lock().hold(app_id, kept, now_ms) {
        // The book changed in between (the runtime is one task, so this is
        // not expected): the caller retires the window the usual way. The
        // window points at the copy until then, so the copy is never freed.
        Box::leak(kept.frame);
        return false;
    }
    crate::ui::shell_feed::request_refresh();
    log("held", app_id, now_ms, None, Some(lease.id()));
    true
}

/// A new client of the panel showed its first frame: hand back the window
/// the gone client left, for the caller to retire (then drop the frame).
pub fn adopt(app_id: &str, now_ms: u64) -> Option<HeldPanel> {
    let held = BOOK.lock().adopt(app_id)?;
    quietly_gone(held.what.lease.id());
    crate::ui::shell_feed::request_refresh();
    log_hold("adopted", app_id, now_ms, &held);
    Some(held.what)
}

/// Panels whose client did not come back in time: they leave the column,
/// and the caller retires the windows they kept (then drops the frames).
pub fn expire(now_ms: u64) -> Vec<HeldPanel> {
    let (count, titles) = {
        let mut book = BOOK.lock();
        let titles: heapless::Vec<ShellNameV1, SHELL_DOCK_SLOTS> = book.expiring(now_ms).collect();
        let mut closing = CLOSING.lock();
        let count = book.expire(now_ms, |app_id, held| {
            log_hold("expired", app_id, now_ms, &held);
            closing.push((held.what, now_ms));
        });
        (count, titles)
    };
    if count > 0 {
        crate::ui::shell_feed::request_refresh();
        // The panel's program did not come back: the panel closes, once.
        for title in titles {
            announce(
                "パネルを閉じました",
                title,
                crate::ui::shell::ShellNoticeKindV1::Attention,
            );
        }
    }
    closed(now_ms)
}

/// Closed panels whose card the shell no longer draws (or that waited
/// `CLOSE_WAIT_MS`): their windows go now, with no leaving effect.
fn closed(now_ms: u64) -> Vec<HeldPanel> {
    if CLOSING.lock().is_empty() {
        return Vec::new();
    }
    // The book before the closing list, as everywhere else.
    let docked = BOOK.lock().docked().count();
    let drawn = super::shell_shown_layout().map(|l| l.dock.iter().flatten().count());
    let mut closing = CLOSING.lock();
    let card_gone = drawn.is_some_and(|n| n <= docked);
    let mut ready = Vec::new();
    let mut i = 0;
    while i < closing.len() {
        if card_gone || now_ms.saturating_sub(closing[i].1) >= CLOSE_WAIT_MS {
            let (held, _) = closing.remove(i);
            quietly_gone(held.lease.id());
            ready.push(held);
        } else {
            i += 1;
        }
    }
    ready
}

/// A live panel's client closed its window or went without a picture to
/// keep: its card goes. A held panel stays.
pub fn forget(app_id: &str) {
    let gone = BOOK.lock().forget(app_id);
    if let Some(title) = gone {
        crate::ui::shell_feed::request_refresh();
        announce(
            "パネルを閉じました",
            title,
            crate::ui::shell::ShellNoticeKindV1::Info,
        );
    }
}

fn log_hold(event: &str, app_id: &str, now_ms: u64, held: &Held<HeldPanel>) {
    crate::serial_println!(
        "[DISPLAY][PANEL_DOCK] {{\"schema\":\"kagiroi.display.panel_dock.v1\",\"event\":\"{}\",\"app_id\":\"{}\",\"monotonic_ms\":{},\"window\":{},\"held_since_ms\":{},\"hold_ms\":{},\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false}}",
        event,
        app_id,
        now_ms,
        held.what.lease.id(),
        held.since_ms,
        now_ms.saturating_sub(held.since_ms)
    );
}

fn log(event: &str, app_id: &str, now_ms: u64, at: Option<(i32, i32)>, window: Option<u16>) {
    let (x, y) = at.unwrap_or((-1, -1));
    crate::serial_println!(
        "[DISPLAY][PANEL_DOCK] {{\"schema\":\"kagiroi.display.panel_dock.v1\",\"event\":\"{}\",\"app_id\":\"{}\",\"monotonic_ms\":{},\"window\":{},\"x\":{},\"y\":{},\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false}}",
        event,
        app_id,
        now_ms,
        window.map_or(-1, i32::from),
        x,
        y
    );
}
