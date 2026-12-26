//! The left button's gestures, one owner each.
//!
//! The pointer driver queues every press and release of the left button
//! with the place it happened (`mouse::take_left_edges`). Once per shell
//! step that queue is taken here, and each press is given to what lies
//! under it, in the order things lie on the screen: the open palette takes
//! every press; then the edge band of a floating window's frame, which
//! reaches just outside it (`dispatch::frame_edge_at`); then the terminal's
//! grid, when its window is in front there; then the shell's own parts on
//! the desktop; then a floating window. That owner gets every edge of the gesture through its release,
//! wherever the pointer goes meanwhile, and nothing else sees them. So a
//! press is taken where it happened even when the step that takes it comes
//! late and the pointer has moved on.
//!
//! A press on the text of a terminal that does not have the keyboard gives
//! it the keyboard first: the shell switches terminals at its next step, and
//! the press and what follows it wait for that step, so that the press that
//! picks a terminal also starts a selection there. A press of the right
//! button opens a menu, one of the middle button pastes.

pub mod clicks;
pub mod gesture;

pub use gesture::{Edges, Owner, Routed};

use crate::drivers::mouse::OtherEdges;
use crate::ui::client_seat::{
    self,
    pointer::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
};
use crate::ui::compositor::DESKTOP_WINDOW;
use crate::util::sync::Mutex;

/// The owner of the gesture under way, from one step to the next.
static OWNER: Mutex<Owner> = Mutex::new(Owner::Nobody);

/// The bits of the right and the middle button (`mouse::take_other_edges`).
const RIGHT: u8 = 0b010;
const MIDDLE: u8 = 0b100;

/// The edges from the press on that waits for its terminal to have the
/// keyboard, and those of the other buttons that do.
static HELD: Mutex<(Edges, OtherEdges)> = Mutex::new((Edges::new(), OtherEdges::new()));

/// The window of the terminal whose text lies at `(x, y)` in front, while
/// another terminal has the keyboard. The first terminal's is the desktop.
fn waiting_terminal_at(x: i32, y: i32) -> Option<u16> {
    use crate::ui::terminal;
    if crate::ui::shell_palette::is_open()
        || crate::ui::shell_menu::is_open()
        || crate::ui::dispatch::frame_edge_at(x, y).is_some()
    {
        return None;
    }
    let id = crate::ui::compositor::topmost_at(x, y)?;
    let slot = if id == DESKTOP_WINDOW {
        terminal::primary_grid_at(x, y).then_some(0)?
    } else {
        terminal::session_of_window(id).filter(|_| terminal::window_grid_at(id, x, y))?
    };
    (slot != terminal::active_session()).then_some(id)
}

/// Gives terminal window `id` the keyboard. The shell switches to it at its
/// next step, which this asks for.
fn give_keyboard(id: u16) {
    if id != DESKTOP_WINDOW {
        crate::ui::compositor::bring_to_front(id);
    }
    crate::ui::compositor::set_focus(Some(id));
    crate::ui::shell_feed::request_refresh();
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("terminal-focus"));
}

/// What lies under a press at `(x, y)`.
fn owner_at(x: i32, y: i32) -> Owner {
    if crate::ui::shell_palette::is_open() {
        return Owner::Shell;
    }
    // A floating window's edge band lies over what is under it, and
    // reaches just outside its frame.
    if crate::ui::dispatch::frame_edge_at(x, y).is_some() {
        return Owner::Window;
    }
    if crate::ui::terminal::pointer_on_grid(x, y) {
        return Owner::Terminal;
    }
    match crate::ui::compositor::topmost_at(x, y) {
        None => Owner::Nobody,
        Some(DESKTOP_WINDOW) => Owner::Shell,
        Some(_) => Owner::Window,
    }
}

/// The pointer's shape for what it carries, or else for what lies under it,
/// and the look of the shell's theme. Called once per shell step, after
/// every owner handled its edges: this is the one place the shape is
/// chosen.
pub fn update_cursor(owner: Owner) {
    use crate::drivers::framebuffer;
    let cfg = crate::ui::shell::shell_config();
    let ground = cfg.theme.ground;
    let dark = u32::from(ground[0]) + u32::from(ground[1]) + u32::from(ground[2]) < 384;
    framebuffer::cursor_set_look(framebuffer::cursor_art::CursorLook::for_ground(
        dark,
        cfg.accent(),
    ));
    let (x, y) = framebuffer::cursor_xy_px();
    framebuffer::cursor_set_shape(cursor_shape(x as i32, y as i32, owner));
}

/// The pointer moved before this step handles its buttons: its shape is
/// chosen again at once, for the gesture under way, so the present that
/// shows the move does not show the shape of where it was.
pub fn refresh_cursor() {
    let owner = *OWNER.lock();
    update_cursor(owner);
}

fn cursor_shape(x: i32, y: i32, owner: Owner) -> crate::drivers::framebuffer::CursorShape {
    use crate::drivers::framebuffer::CursorShape;
    use crate::ui::shell::ShellHitV1;
    // What is carried keeps its shape wherever the pointer goes.
    if let Some(shape) = crate::ui::dispatch::carry_shape() {
        return shape;
    }
    if let Some(edges) = client_seat::edges() {
        return crate::ui::dispatch::edges_shape(edges);
    }
    let ui = crate::ui::shell::shell_ui();
    let divider = |split: u8| {
        let stacked = crate::ui::window::shell_shown_layout().and_then(|layout| {
            layout
                .dividers
                .iter()
                .flatten()
                .find(|d| d.split == split)
                .map(|d| d.stacked)
        });
        match stacked {
            Some(true) => CursorShape::ResizeNS,
            Some(false) => CursorShape::ResizeEW,
            None => CursorShape::Grab,
        }
    };
    match ui.pressed {
        ShellHitV1::Tab(_) | ShellHitV1::Header(_) | ShellHitV1::Scroll => {
            return CursorShape::Grabbing;
        }
        ShellHitV1::Divider(split) => return divider(split),
        _ => {}
    }
    // A drag over the terminal's text selects it, wherever it goes.
    if owner == Owner::Terminal {
        return CursorShape::IBeam;
    }
    if crate::ui::shell_palette::is_open()
        || crate::ui::shell_menu::covers(x, y)
        || crate::ui::shell_toast::covers(x, y)
    {
        return CursorShape::Arrow;
    }
    if crate::ui::dispatch::frame_edge_at(x, y).is_some() {
        return crate::ui::dispatch::hover_shape(x, y);
    }
    if crate::ui::terminal::pointer_on_grid(x, y) {
        return CursorShape::IBeam;
    }
    match crate::ui::compositor::topmost_at(x, y) {
        Some(DESKTOP_WINDOW) => match ui.hover {
            ShellHitV1::Tab(_) | ShellHitV1::Header(_) | ShellHitV1::Scroll => CursorShape::Grab,
            ShellHitV1::Divider(split) => divider(split),
            _ => CursorShape::Arrow,
        },
        Some(_) if crate::ui::memo::over_text(x, y) => CursorShape::IBeam,
        Some(_) => crate::ui::dispatch::hover_shape(x, y),
        None => CursorShape::Arrow,
    }
}

/// Takes the edges the driver queued since the last step and gives each to
/// the owner of its gesture. Called once per shell step, before any owner
/// handles the pointer.
pub fn route() -> Routed {
    let (mut edges, mut others) = core::mem::take(&mut *HELD.lock());
    // What waited one step for its terminal does not wait again: if the
    // keyboard could not go there, the press goes to what lies there.
    let waited = !edges.is_empty() || !others.is_empty();
    let Some(taken) = crate::drivers::mouse::take_left_edges() else {
        *OWNER.lock() = Owner::Nobody;
        client_seat::lost();
        crate::ui::shell_menu::close();
        return Routed {
            lost: true,
            ..Default::default()
        };
    };
    for edge in taken {
        let _ = edges.push_back(edge);
    }
    for edge in crate::drivers::mouse::take_other_edges() {
        let _ = others.push_back(edge);
    }
    // What an entry of the menu does runs without a lock of the router's.
    let edges = menu_takes(edges);
    let mut asks = None;
    let mut waits = |x: i32, y: i32| {
        if !waited && asks.is_none() {
            asks = waiting_terminal_at(x, y);
        }
        asks.is_some()
    };
    let mut owner = OWNER.lock();
    let (now, held) = gesture::until_waiting(*owner, edges, &mut waits);
    for &(x, y, down) in now.iter() {
        let on_window = down && owner_at(x, y) == Owner::Window;
        client_seat::button(BTN_LEFT, down, (x, y), on_window);
    }
    let routed = gesture::split(&mut owner, now, owner_at);
    drop(owner);
    let held_others = other_buttons(others, &mut waits);
    *HELD.lock() = (held, held_others);
    if let Some(id) = asks {
        give_keyboard(id);
    } else if routed.terminal.iter().any(|&(_, _, down)| down) {
        // The terminal that has the keyboard among the terminals: it gets it
        // back from a client's window too.
        keyboard_to_active_terminal();
    }
    let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
    crate::ui::shell_menu::hover(x as i32, y as i32);
    crate::ui::shell_menu::tick(crate::orchestrator::monotonic_ms());
    crate::ui::shell_toast::hover(x as i32, y as i32);
    crate::ui::shell_toast::tick(crate::orchestrator::monotonic_ms());
    crate::ui::shell_palette::slide_tick(crate::orchestrator::monotonic_ms());
    routed
}

/// Gives the keyboard to the terminal that is active among the terminals,
/// when something that is no terminal has it.
fn keyboard_to_active_terminal() {
    use crate::ui::terminal;
    let id = terminal::session_windows()[terminal::active_session()].unwrap_or(DESKTOP_WINDOW);
    if crate::ui::compositor::focused_id() != Some(id) {
        give_keyboard(id);
    }
}

/// The edges an open menu does not take. It has every gesture that begins
/// while it is open, through the release.
fn menu_takes(edges: Edges) -> Edges {
    static TAKING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    use core::sync::atomic::Ordering;
    let mut left = Edges::new();
    for (x, y, down) in edges {
        if down {
            TAKING.store(crate::ui::shell_menu::is_open(), Ordering::Relaxed);
        }
        if TAKING.load(Ordering::Relaxed) {
            crate::ui::shell_menu::button(x, y, down);
        } else if !crate::ui::shell_toast::button(x, y, down) {
            // A card of a notice has the presses on it; beside the cards
            // they go where they would have gone.
            let _ = left.push_back((x, y, down));
        }
    }
    left
}

/// The right and the middle button: a press opens a menu or pastes. Returns
/// those that wait for their terminal to have the keyboard.
fn other_buttons(edges: OtherEdges, waits: &mut dyn FnMut(i32, i32) -> bool) -> OtherEdges {
    let mut held = OtherEdges::new();
    for (button, x, y, down) in edges {
        if !held.is_empty() || waits(x, y) {
            let _ = held.push_back((button, x, y, down));
            continue;
        }
        let target = (owner_at(x, y) == Owner::Window)
            .then(|| crate::ui::compositor::wayland_pointer_target(x, y))
            .flatten();
        if down && let Some((lease, ..)) = target {
            crate::ui::compositor::set_focus(Some(lease.id()));
            crate::ui::compositor::bring_to_front(lease.id());
        }
        client_seat::button(
            if button == RIGHT {
                BTN_RIGHT
            } else {
                BTN_MIDDLE
            },
            down,
            (x, y),
            target.is_some(),
        );
        if !down || target.is_some() {
            continue;
        }
        crate::ui::shell_menu::close();
        let on_text = terminal_text_at(x, y);
        if on_text {
            keyboard_to_active_terminal();
        }
        if button == RIGHT {
            crate::ui::shell_menu::open(x, y);
        } else if button == MIDDLE && on_text {
            crate::ui::runtime::record_input(crate::ui::runtime::UiInput::Key(
                crate::drivers::keyboard::KeyEvent::CtrlV,
            ));
        }
    }
    held
}

/// True on the text of the terminal that has the keyboard among the
/// terminals.
fn terminal_text_at(x: i32, y: i32) -> bool {
    !crate::ui::shell_palette::is_open() && crate::ui::terminal::pointer_on_grid(x, y)
}
