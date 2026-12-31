//! The pointer on floating windows: the buttons of a title bar, a move by
//! the title bar, a resize by the edges of the frame, and the hover cursor.
//!
//! A carried window is not drawn here. `follow_pointer`, which the
//! compositor calls once per drawn frame, places it where the pointer is: a
//! move sets the window's rectangle, a resize shows its frame at the new
//! size (`set_resize_preview`). That frame draws it through the ordinary
//! damage path on every renderer. A resize commits its size once, on
//! release: no surface is allocated and no client configured per move.

use super::window::geometry::{self, FrameEdges, Framed};
use super::window::{self, Rect};
use crate::drivers::framebuffer;
use crate::drivers::framebuffer::CursorShape;
use crate::util::sync::Mutex;

/// Two presses on the same title bar within this time maximize the window
/// or restore it.
const DOUBLE_CLICK_MS: u64 = 400;
/// How far inside or outside an edge of a frame a press still takes it.
const EDGE_GRAB_PX: i32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    Min,
    Max,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Carry {
    /// The window's top left follows the pointer at this offset.
    Move { offx: i32, offy: i32 },
    /// These edges of the frame the window had follow the pointer from
    /// where it was pressed.
    Resize {
        edges: FrameEdges,
        start: Rect,
        press_x: i32,
        press_y: i32,
    },
}

struct DragState {
    /// The window carried while the left button is held, and how.
    carry: Option<(u16, Carry)>,
    /// The pointer position the carried window was last placed for.
    placed_for: (i32, i32),
    /// A title-bar button pressed, acted on when the button is released
    /// over it.
    btn_hit: Option<(BtnKind, u16)>,
    last_click_id: u16,
    last_click_ms: u64,
}

static DRAG: Mutex<DragState> = Mutex::new(DragState {
    carry: None,
    placed_for: (i32::MIN, i32::MIN),
    btn_hit: None,
    last_click_id: 0,
    last_click_ms: 0,
});

fn pointer_xy() -> (i32, i32) {
    let (x, y) = framebuffer::cursor_xy_px();
    (x as i32, y as i32)
}

/// Where a carried window stays: the desktop's work area, or the screen
/// before the desktop is laid out.
fn carry_bounds() -> Option<Rect> {
    super::compositor::desktop_work_area().or_else(|| {
        framebuffer::fb_size().map(|(w, h)| Rect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        })
    })
}

/// Places the carried window for the pointer at `(mx, my)`. False when the
/// window is gone.
fn place((id, how): (u16, Carry), mx: i32, my: i32) -> bool {
    let Some(rect) = super::compositor::get_window_rect(id) else {
        return false;
    };
    let Some(bounds) = carry_bounds() else {
        return true;
    };
    match how {
        Carry::Move { offx, offy } => {
            let (x, y) = geometry::carried_origin(mx - offx, my - offy, rect.w, rect.h, bounds);
            if (x, y) != (rect.x, rect.y) {
                let _ = super::compositor::set_window_pos(id, x, y);
            }
        }
        Carry::Resize {
            edges,
            start,
            press_x,
            press_y,
        } => {
            let frame = geometry::resized_frame(start, edges, mx - press_x, my - press_y, bounds);
            super::compositor::set_resize_preview(id, Some(frame));
        }
    }
    true
}

/// Places the window the pointer carries where the pointer is now. The
/// compositor calls this once per drawn frame, before it draws; it does
/// nothing while no window is carried or the pointer stayed where it was.
pub fn follow_pointer() {
    let Some(mut drag) = DRAG.try_lock() else {
        return;
    };
    let Some(carry) = drag.carry else {
        return;
    };
    let pointer = pointer_xy();
    if drag.placed_for == pointer {
        return;
    }
    drag.placed_for = pointer;
    if !place(carry, pointer.0, pointer.1) {
        drag.carry = None;
        super::compositor::set_resize_preview(carry.0, None);
    }
}

/// Ends a carry on release: the window is placed for the last pointer
/// position, and a resize commits the size it shows, once.
fn finish(carry: (u16, Carry), mx: i32, my: i32) {
    let (id, how) = carry;
    let present = place(carry, mx, my);
    if let Carry::Resize { .. } = how {
        if present
            && let Some(frame) = super::compositor::resize_preview_rect(id)
            && super::compositor::get_window_rect(id) != Some(frame)
        {
            let _ = super::compositor::set_window_rect(id, frame);
        }
        // What the commit did not cover (a size the pool could not give)
        // is damaged back to the window's own rectangle here.
        super::compositor::set_resize_preview(id, None);
    }
}

fn framed(id: u16) -> Framed {
    if id == super::compositor::DESKTOP_WINDOW {
        Framed::Desktop
    } else if !super::compositor::window_has_server_chrome(id) {
        Framed::Client
    } else if super::compositor::is_maximized(id) {
        Framed::Maximized
    } else {
        Framed::Window
    }
}

/// The floating window whose frame's edge band (`EDGE_GRAB_PX` inside or
/// outside the frame) lies at (x, y), topmost first, and the edges there.
/// `None` where no frame that can be resized has an edge: a window over
/// another's edge hides it, and neither a maximized window nor the desktop
/// itself has one.
pub(crate) fn frame_edge_at(x: i32, y: i32) -> Option<(u16, FrameEdges)> {
    let id = super::compositor::topmost_near(x, y, EDGE_GRAB_PX)?;
    let frame = super::compositor::get_window_rect(id)?;
    let edges = geometry::grabbed_edges(framed(id), frame, x, y, EDGE_GRAB_PX);
    edges.any().then_some((id, edges))
}

/// The pointer's shape over a floating window at `(mx, my)`: the edges of
/// its frame show the way they resize it.
pub(crate) fn hover_shape(mx: i32, my: i32) -> CursorShape {
    if let Some((_, edges)) = frame_edge_at(mx, my) {
        return edges_shape(edges);
    }
    let Some(id) = super::compositor::topmost_at(mx, my) else {
        return CursorShape::Arrow;
    };
    let Some(r) = super::compositor::get_window_rect(id) else {
        return CursorShape::Arrow;
    };
    edges_shape(geometry::grabbed_edges(framed(id), r, mx, my, EDGE_GRAB_PX))
}

/// The pointer's shape while a window is carried: a move grabs it, a
/// resize shows the way its edges go. `None` while none is carried.
pub(crate) fn carry_shape() -> Option<CursorShape> {
    let drag = DRAG.try_lock()?;
    let (_, how) = drag.carry?;
    Some(match how {
        Carry::Move { .. } => CursorShape::Grabbing,
        Carry::Resize { edges, .. } => edges_shape(edges),
    })
}

pub(crate) fn edges_shape(e: FrameEdges) -> CursorShape {
    if (e.left && e.top) || (e.right && e.bottom) {
        CursorShape::ResizeNWSE
    } else if (e.right && e.top) || (e.left && e.bottom) {
        CursorShape::ResizeNESW
    } else if e.left || e.right {
        CursorShape::ResizeEW
    } else if e.top || e.bottom {
        CursorShape::ResizeNS
    } else {
        CursorShape::Arrow
    }
}

/// A press of the left button at `(mx, my)` that the shell did not take.
fn press(drag: &mut DragState, mx: i32, my: i32) {
    // A frame's edge band reaches just outside it.
    let Some(id) = frame_edge_at(mx, my)
        .map(|(id, _)| id)
        .or_else(|| super::compositor::topmost_at(mx, my))
    else {
        return;
    };
    let Some(r) = super::compositor::get_window_rect(id) else {
        return;
    };
    let framed = framed(id);
    if matches!(framed, Framed::Desktop | Framed::Client) {
        super::compositor::set_focus(Some(id));
        super::compositor::bring_to_front(id);
        return;
    }
    // The buttons of the title bar act on release. A window that draws its
    // own header takes its own presses.
    let titled = super::compositor::window_has_title(id);
    let (min, max, close) = window::button_rects_for_rect(r);
    for (rect, kind) in [
        (close, BtnKind::Close),
        (max, BtnKind::Max),
        (min, BtnKind::Min),
    ] {
        if titled && window::hit_rect(rect, mx, my) {
            drag.btn_hit = Some((kind, id));
            return;
        }
    }
    let edges = geometry::grabbed_edges(framed, r, mx, my, EDGE_GRAB_PX);
    let carry = if edges.any() {
        Carry::Resize {
            edges,
            start: r,
            press_x: mx,
            press_y: my,
        }
    } else if titled && window::hit_test_titlebar_rect(r, mx, my) {
        let now = crate::orchestrator::monotonic_ms();
        let double =
            drag.last_click_id == id && now.saturating_sub(drag.last_click_ms) <= DOUBLE_CLICK_MS;
        drag.last_click_id = if double { 0 } else { id };
        drag.last_click_ms = now;
        if double {
            // It damages where the window was and where it is now.
            super::compositor::toggle_maximize(id);
            return;
        }
        Carry::Move {
            offx: mx - r.x,
            offy: my - r.y,
        }
    } else {
        // The client: brought to the front and focused.
        super::compositor::set_focus(Some(id));
        super::compositor::bring_to_front(id);
        return;
    };
    super::compositor::set_focus(Some(id));
    super::compositor::bring_to_front(id);
    drag.carry = Some((id, carry));
    drag.placed_for = (mx, my);
}

/// A window that draws its own header asks to be moved by the pointer that
/// pressed it there: it is carried like any window, until the button is
/// released. One that is up again by now carries nothing.
pub(crate) fn carry_client_window(id: u16) {
    if crate::drivers::mouse::buttons_state() & 1 == 0 {
        return;
    }
    let Some(r) = super::compositor::get_window_rect(id) else {
        return;
    };
    let (mx, my) = pointer_xy();
    let mut drag = DRAG.lock();
    if drag.carry.is_none() {
        drag.carry = Some((
            id,
            Carry::Move {
                offx: mx - r.x,
                offy: my - r.y,
            },
        ));
        drag.placed_for = (mx, my);
    }
}

/// A title-bar button released where it was pressed. The window manager
/// damages what changes: the window where it was and where it is, and the
/// frames whose focus changes.
fn press_button(kind: BtnKind, target: u16) {
    match kind {
        BtnKind::Close => super::shell_palette::close_window(target),
        BtnKind::Min => {
            let _ = super::compositor::minimize_window(target);
        }
        BtnKind::Max => super::compositor::toggle_maximize(target),
    }
}

/// Whether `(x, y)` is on the `kind` button of window `target`'s title bar.
fn on_button(kind: BtnKind, target: u16, x: i32, y: i32) -> bool {
    let Some(r) = super::compositor::get_window_rect(target) else {
        return false;
    };
    let (min, max, close) = window::button_rects_for_rect(r);
    let rect = match kind {
        BtnKind::Min => min,
        BtnKind::Max => max,
        BtnKind::Close => close,
    };
    window::hit_rect(rect, x, y)
}

/// One step of the main loop for the floating windows: the presses and
/// releases the pointer router gave them (`ui::pointer`), each handled at
/// the place it happened. The pointer's shape is chosen by the router
/// (`ui::pointer::update_cursor`). `lost` says edges were
/// lost: a carry under way ends where the pointer is. The carried window
/// itself moves with the drawn frames (`follow_pointer`).
pub fn step(edges: &crate::ui::pointer::Edges, lost: bool) {
    let mut drag = DRAG.lock();
    if lost {
        drag.btn_hit = None;
        if let Some(carry) = drag.carry.take() {
            drop(drag);
            let (mx, my) = pointer_xy();
            finish(carry, mx, my);
            drag = DRAG.lock();
        }
    }
    for &(x, y, down) in edges {
        if down {
            if drag.carry.is_none() {
                press(&mut drag, x, y);
            }
        } else if let Some(carry) = drag.carry.take() {
            drop(drag);
            finish(carry, x, y);
            drag = DRAG.lock();
        } else if let Some((kind, target)) = drag.btn_hit.take()
            && on_button(kind, target, x, y)
        {
            drop(drag);
            press_button(kind, target);
            drag = DRAG.lock();
        }
    }
}

/// True while a window is carried (or the carry is being changed).
pub fn is_dragging() -> bool {
    if let Some(guard) = DRAG.try_lock() {
        guard.carry.is_some()
    } else {
        true
    }
}
