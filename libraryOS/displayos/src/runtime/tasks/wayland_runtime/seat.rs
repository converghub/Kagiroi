// The seat of the ordinary build: the pointer and the keyboard of the desktop
// as the clients' windows see them (`ui::client_seat` holds their rules).

use crate::ui::client_seat::{
    Input, keys,
    pointer::{BTN_LEFT, Event as PointerEvent, Pointer, Surface as SeatSurface},
};

const WL_POINTER_EVT_ENTER: u16 = 0;
const WL_POINTER_EVT_LEAVE: u16 = 1;
const WL_POINTER_EVT_MOTION: u16 = 2;
const WL_POINTER_EVT_BUTTON: u16 = 3;
const WL_POINTER_EVT_AXIS: u16 = 4;
const WL_POINTER_EVT_FRAME: u16 = 5;
const WL_POINTER_EVT_AXIS_SOURCE: u16 = 6;
const WL_POINTER_EVT_AXIS_DISCRETE: u16 = 8;
const WL_KEYBOARD_EVT_REPEAT_INFO: u16 = 5;
/// How a client repeats a key that is held: so many times a second, after so
/// many milliseconds.
const KEY_REPEAT_RATE: i32 = 25;
const KEY_REPEAT_DELAY_MS: i32 = 400;
const WL_KEYBOARD_EVT_ENTER: u16 = 1;
const WL_KEYBOARD_EVT_LEAVE: u16 = 2;
const WL_KEYBOARD_EVT_KEY: u16 = 3;
/// How far one notch of the wheel scrolls, in the protocol's 24.8 numbers.
const WHEEL_NOTCH: i32 = 10 * 256;
/// Motion is dropped for a client that leaves this much unread; presses,
/// releases and the wheel never are.
const MOTION_BACKLOG: usize = 64 * 1024;

/// The press a client may ask to carry its window by.
#[derive(Clone, Copy)]
struct SeatPress {
    surface: SeatSurface,
    serial: u32,
    at: (i32, i32),
}

/// Edges of a window that follow the pointer.
#[derive(Clone, Copy)]
struct EdgeDrag {
    window: crate::ui::window::ownership::WindowLease,
    edges: crate::ui::window::geometry::FrameEdges,
    start: Rect,
    from: (i32, i32),
    /// Where the pointer let go.
    released: Option<(i32, i32)>,
    asked: Option<(i32, i32)>,
}

struct ClientSeat {
    pointer: Pointer,
    keys: keys::Keys,
    keyboard: Option<SeatSurface>,
    keyboard_group: u32,
    press: Option<SeatPress>,
    /// The window manager carries the window the pointer pressed on.
    carried: bool,
    edge_drag: Option<EdgeDrag>,
    /// A press went to the shell or the terminal and is not over: the pointer
    /// is theirs wherever it goes.
    elsewhere: bool,
    clipboard: ClipboardSeat,
    composers: Vec<(u32, Composer)>,
    composing: Option<Composing>,
}

impl ClientSeat {
    const fn new() -> Self {
        Self {
            pointer: Pointer::new(),
            keys: keys::Keys::new(),
            keyboard: None,
            keyboard_group: 0,
            press: None,
            carried: false,
            edge_drag: None,
            elsewhere: false,
            clipboard: ClipboardSeat::new(),
            composers: Vec::new(),
            composing: None,
        }
    }
}

fn objects_with_role(client: &WaylandClient, role: ObjectRole) -> heapless::Vec<u32, 8> {
    client
        .objects
        .iter()
        .filter(|(_, r)| **r == role)
        .map(|(id, _)| *id)
        .take(8)
        .collect()
}

fn desktop_keyboard_group() -> u32 {
    match crate::ui::shell::shell_keyboard() {
        crate::ui::shell::ShellKeyboardV1::Us => 0,
        crate::ui::shell::ShellKeyboardV1::Jis => 1,
    }
}

/// Tells the client's keyboards which modifiers and layout are active.
fn queue_seat_modifiers(client: &mut WaylandClient, depressed: u32, locked: u32, group: u32) {
    let serial = client.next_serial();
    let mut event = Vec::new();
    for value in [serial, depressed, 0, locked, group] {
        push_u32(&mut event, value);
    }
    for keyboard in objects_with_role(client, ObjectRole::Keyboard) {
        queue_event(client, keyboard, WL_KEYBOARD_EVT_MODIFIERS, &event);
    }
}

fn queue_keyboard_repeat(client: &mut WaylandClient, keyboard: u32) {
    if client
        .resource_versions
        .get(&keyboard)
        .copied()
        .unwrap_or(1)
        >= 4
    {
        let mut event = Vec::new();
        push_i32(&mut event, KEY_REPEAT_RATE);
        push_i32(&mut event, KEY_REPEAT_DELAY_MS);
        queue_event(client, keyboard, WL_KEYBOARD_EVT_REPEAT_INFO, &event);
    }
}

impl WaylandRuntime {
    fn seat_client(&mut self, tag: u32) -> Option<&mut WaylandClient> {
        self.clients.iter_mut().find(|c| c.tag == tag)
    }

    /// The surface a client's window shows.
    fn surface_of_window(
        &self,
        window: crate::ui::window::ownership::WindowLease,
    ) -> Option<SeatSurface> {
        self.clients.iter().find_map(|client| {
            let id = client
                .toplevels
                .values()
                .find(|t| t.window == Some(window) && t.visible)
                .map(|t| t.wl_surface_id)
                .or_else(|| {
                    client
                        .popups
                        .values()
                        .find(|p| p.window == Some(window) && p.visible)
                        .map(|p| p.wl_surface_id)
                })?;
            Some(SeatSurface {
                client: client.tag,
                id,
            })
        })
    }

    fn window_of_surface(
        &self,
        surface: SeatSurface,
    ) -> Option<crate::ui::window::ownership::WindowLease> {
        let client = self.clients.iter().find(|c| c.tag == surface.client)?;
        let xdg = client.surfaces.get(&surface.id)?.xdg_surface_id;
        window_of_xdg_surface(client, xdg)
    }

    /// The surface the pointer lies on at (x, y), and where on it.
    fn surface_at(&self, (x, y): (i32, i32)) -> Option<(SeatSurface, i32, i32)> {
        let (window, x, y) = crate::ui::compositor::wayland_pointer_target(x, y)?;
        Some((self.surface_of_window(window)?, x, y))
    }

    /// Where (x, y) is on the surface the pointer is held by, which may be
    /// outside of it.
    fn on_focus(&self, (x, y): (i32, i32)) -> Option<(i32, i32)> {
        let window = self.window_of_surface(self.seat.pointer.focus()?)?;
        let (ox, oy) = crate::ui::compositor::client_buffer_origin(window)?;
        Some((x - ox, y - oy))
    }

    fn tell_pointer(&mut self, events: &[PointerEvent], ms: u64) {
        for event in events.iter().copied() {
            let surface = match event {
                PointerEvent::Enter(s, ..)
                | PointerEvent::Leave(s)
                | PointerEvent::Motion(s, ..)
                | PointerEvent::Button(s, ..)
                | PointerEvent::Wheel(s, _) => s,
            };
            let Some(client) = self.seat_client(surface.client) else {
                continue;
            };
            if !client.surfaces.contains_key(&surface.id) {
                continue;
            }
            let pointers = objects_with_role(client, ObjectRole::Pointer);
            let mut body = Vec::new();
            let opcode = match event {
                PointerEvent::Enter(_, x, y) => {
                    let serial = client.next_serial();
                    push_u32(&mut body, serial);
                    push_u32(&mut body, surface.id);
                    push_i32(&mut body, pointer_fixed(client, surface.id, x));
                    push_i32(&mut body, pointer_fixed(client, surface.id, y));
                    for pointer in pointers.iter() {
                        client.pointer_focus.insert(
                            *pointer,
                            Some(PointerEnter {
                                surface: surface.id,
                                serial,
                                xy: [x, y],
                            }),
                        );
                    }
                    WL_POINTER_EVT_ENTER
                }
                PointerEvent::Leave(_) => {
                    let serial = client.next_serial();
                    push_u32(&mut body, serial);
                    push_u32(&mut body, surface.id);
                    for focus in client.pointer_focus.values_mut() {
                        *focus = None;
                    }
                    forget_client_cursor(client);
                    WL_POINTER_EVT_LEAVE
                }
                PointerEvent::Motion(_, x, y) => {
                    if client.sendq.len() > MOTION_BACKLOG {
                        continue;
                    }
                    push_u32(&mut body, ms as u32);
                    push_i32(&mut body, pointer_fixed(client, surface.id, x));
                    push_i32(&mut body, pointer_fixed(client, surface.id, y));
                    WL_POINTER_EVT_MOTION
                }
                PointerEvent::Button(_, button, down) => {
                    let serial = client.next_serial();
                    let pid = client.peer_pid;
                    push_u32(&mut body, serial);
                    push_u32(&mut body, ms as u32);
                    push_u32(&mut body, u32::from(button));
                    push_u32(&mut body, u32::from(down));
                    crate::trace::klog2::emit_input_event_routed(
                        surface.id,
                        pid,
                        abi::input::INPUT_KIND_POINTER,
                        u32::from(down) as _,
                    );
                    if down {
                        self.seat.press = Some(SeatPress {
                            surface,
                            serial,
                            at: (0, 0),
                        });
                    }
                    WL_POINTER_EVT_BUTTON
                }
                PointerEvent::Wheel(_, ticks) => {
                    push_u32(&mut body, ms as u32);
                    push_u32(&mut body, 0);
                    push_i32(&mut body, ticks.saturating_mul(-WHEEL_NOTCH));
                    WL_POINTER_EVT_AXIS
                }
            };
            let Some(client) = self.seat_client(surface.client) else {
                continue;
            };
            for pointer in pointers {
                let grouped = client.resource_versions.get(&pointer).copied().unwrap_or(1) >= 5;
                if grouped && let PointerEvent::Wheel(_, ticks) = event {
                    // It is a wheel, and this is so many of its notches.
                    queue_event(client, pointer, WL_POINTER_EVT_AXIS_SOURCE, &[0; 4]);
                    let mut notches = Vec::new();
                    push_u32(&mut notches, 0);
                    push_i32(&mut notches, ticks.saturating_neg());
                    queue_event(client, pointer, WL_POINTER_EVT_AXIS_DISCRETE, &notches);
                }
                queue_event(client, pointer, opcode, &body);
                if grouped {
                    queue_event(client, pointer, WL_POINTER_EVT_FRAME, &[]);
                }
            }
        }
    }

    /// One service of the seat: what the input devices did since the last one
    /// goes to the clients in the order it happened, then the pointer and the
    /// keyboard are where they are now.
    fn service_seat(&mut self, now_ms: u64) {
        crate::ui::client_seat::serve(!self.clients.is_empty());
        if self.clients.is_empty() {
            self.seat = ClientSeat::new();
            self.show_composing();
            return;
        }
        let clients = &self.clients;
        let alive = |s: SeatSurface| {
            clients
                .iter()
                .any(|c| c.tag == s.client && c.surfaces.contains_key(&s.id))
        };
        self.seat.pointer.retain(alive);
        if let Some(gone) = self.seat.keyboard.filter(|s| !alive(*s)) {
            self.seat.keyboard = None;
            self.seat.keys.leave();
            if let Some(client) = self.seat_client(gone.client) {
                text_inputs_follow(client, None);
            }
        }
        self.settle_composing();
        self.service_clipboard(now_ms);
        match crate::ui::client_seat::take() {
            Some(inputs) => {
                for input in inputs.iter() {
                    self.take_input(*input);
                }
            }
            None => {
                let mut events = Vec::new();
                self.seat.pointer.lost(&mut |e| events.push(e));
                self.tell_pointer(&events, now_ms);
                self.seat.keys.lost();
                self.seat.carried = false;
                self.seat.elsewhere = false;
                self.release_edges(None);
            }
        }
        self.follow_keyboard(crate::ui::compositor::keyboard_client());
        if let Some(focus) = self.seat.keyboard
            && let Some(client) = self.seat_client(focus.client)
        {
            // A text input that came after the keyboard hears of it too.
            text_inputs_follow(client, Some(focus.id));
        }
        self.show_composing();
        self.start_drags();
        self.service_edge_drag(now_ms);
        if !self.seat.carried && self.seat.edge_drag.is_none_or(|d| d.released.is_some()) {
            let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
            let at = (x as i32, y as i32);
            let under = if self.seat.elsewhere {
                None
            } else {
                self.surface_at(at)
            };
            let own = self.on_focus(at);
            let mut events = Vec::new();
            self.seat.pointer.moved(under, own, &mut |e| events.push(e));
            self.tell_pointer(&events, now_ms);
        }
        // Over the handles of a window, and while its edges are dragged, the
        // pointer is the desktop's own: it shows the way they go.
        let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
        let edges = match self.seat.edge_drag.filter(|d| d.released.is_none()) {
            Some(drag) => Some(drag.edges),
            None if self.seat.carried || self.seat.elsewhere || self.seat.pointer.held() => None,
            None => crate::ui::compositor::client_handle_at(x as i32, y as i32),
        };
        crate::ui::client_seat::set_edges(edges);
        let on = self.seat.pointer.focus().map(|s| s.client);
        for client in self.clients.iter_mut() {
            if edges.is_some() {
                set_client_cursor_aside(client);
            } else if on == Some(client.tag) {
                show_client_cursor(client);
            }
            service_toplevel_states(client, now_ms);
        }
    }

    fn take_input(&mut self, input: Input) {
        match input {
            Input::Button {
                button,
                down,
                at,
                on,
                ms,
            } => {
                if down {
                    let target = on.and_then(|window| self.surface_of_window(window));
                    // A menu goes with a press that is not its client's.
                    for client in self.clients.iter_mut() {
                        if target.map(|t| t.client) != Some(client.tag) {
                            dismiss_grabs(client);
                        }
                    }
                    if target.is_none() {
                        if button == BTN_LEFT {
                            self.seat.elsewhere = true;
                        }
                        return;
                    }
                    self.follow_keyboard(crate::ui::compositor::keyboard_client());
                    if self.seat.composing.map(|on| on.client) == target.map(|t| t.client) {
                        self.finish_composing();
                    }
                } else if button == BTN_LEFT {
                    self.seat.elsewhere = false;
                    if core::mem::take(&mut self.seat.carried) {
                        return;
                    }
                    if self.seat.edge_drag.is_some_and(|d| d.released.is_none()) {
                        self.release_edges(Some(at));
                        return;
                    }
                }
                let under = self.surface_at(at);
                let own = self.on_focus(at);
                let mut events = Vec::new();
                self.seat
                    .pointer
                    .button(button, down, under, own, &mut |e| events.push(e));
                self.tell_pointer(&events, ms);
                if down && let Some(press) = self.seat.press.as_mut() {
                    press.at = at;
                }
            }
            Input::Wheel { ticks, at, ms } => {
                if self.seat.carried || self.seat.elsewhere {
                    return;
                }
                let under = self.surface_at(at);
                let own = self.on_focus(at);
                let mut events = Vec::new();
                self.seat
                    .pointer
                    .wheel(ticks, under, own, &mut |e| events.push(e));
                self.tell_pointer(&events, ms);
            }
            Input::Key {
                code,
                down,
                ms,
                typed,
                shift,
                on,
            } => {
                // It is the window's that had the keyboard when it was
                // pressed, whichever has it by now.
                self.follow_keyboard(on);
                if down
                    && let Some(key) = typed
                    && !self.seat.keys.told(code)
                    && self.compose(&key, shift, self.seat.keys.desktop_key(code))
                {
                    self.seat.keys.keep(code);
                    return;
                }
                if down && let Some(key) = typed {
                    self.switch_desk(&key);
                }
                let focus = self.seat.keyboard;
                let group = self.seat.keyboard_group;
                let change = self.seat.keys.change(code, down, focus.is_some());
                let mods = (self.seat.keys.depressed(), self.seat.keys.locked());
                let Some(focus) = focus else {
                    return;
                };
                let Some(client) = self.seat_client(focus.client) else {
                    return;
                };
                if change.key {
                    let serial = client.next_serial();
                    let mut body = Vec::new();
                    for value in [serial, ms as u32, u32::from(code), u32::from(down)] {
                        push_u32(&mut body, value);
                    }
                    for keyboard in objects_with_role(client, ObjectRole::Keyboard) {
                        queue_event(client, keyboard, WL_KEYBOARD_EVT_KEY, &body);
                    }
                }
                if change.modifiers {
                    queue_seat_modifiers(client, mods.0, mods.1, group);
                }
            }
            Input::Switch(key) => {
                self.follow_keyboard(crate::ui::compositor::keyboard_client());
                if !self.compose(&key, false, true) {
                    self.switch_desk(&key);
                }
            }
        }
    }

    /// The keyboard goes where the desktop's focus is: to the window's own
    /// surface, or to the menu that took its input.
    fn follow_keyboard(&mut self, window: Option<crate::ui::window::ownership::WindowLease>) {
        let target = window.and_then(|window| {
            let toplevel = self.surface_of_window(window)?;
            let client = self.clients.iter().find(|c| c.tag == toplevel.client)?;
            let xdg = client.surfaces.get(&toplevel.id)?.xdg_surface_id;
            let id = grabbing_popup(client, xdg).map_or(toplevel.id, |p| p.wl_surface_id);
            // A client that has no keyboard object yet is entered once it
            // has one.
            objects_with_role(client, ObjectRole::Keyboard)
                .first()
                .is_some()
                .then_some(SeatSurface {
                    client: toplevel.client,
                    id,
                })
        });
        let group = desktop_keyboard_group();
        let layout_changed = self.seat.keyboard_group != group;
        self.seat.keyboard_group = group;
        if target == self.seat.keyboard {
            if layout_changed && let Some(target) = target {
                let mods = (self.seat.keys.depressed(), self.seat.keys.locked());
                if let Some(client) = self.seat_client(target.client) {
                    queue_seat_modifiers(client, mods.0, mods.1, group);
                }
            }
            return;
        }
        // The menus of a window that loses the keyboard go with it.
        for client in self.clients.iter_mut() {
            if target.map(|t| t.client) != Some(client.tag) {
                dismiss_grabs(client);
            }
        }
        if let Some(old) = self.seat.keyboard {
            self.finish_composing();
            self.seat.keyboard = None;
            self.seat.keys.leave();
            if let Some(client) = self.seat_client(old.client) {
                text_inputs_follow(client, None);
                let serial = client.next_serial();
                let mut body = Vec::new();
                push_u32(&mut body, serial);
                push_u32(&mut body, old.id);
                for keyboard in objects_with_role(client, ObjectRole::Keyboard) {
                    queue_event(client, keyboard, WL_KEYBOARD_EVT_LEAVE, &body);
                }
            }
        }
        let Some(target) = target else {
            return;
        };
        let held = self.seat.keys.enter();
        let mods = (self.seat.keys.depressed(), self.seat.keys.locked());
        let Some(client) = self.seat_client(target.client) else {
            return;
        };
        // A client knows what it can paste before it has the keyboard.
        let generation = crate::ui::clipboard::generation();
        if client.told_clipboard != Some(generation) {
            client.told_clipboard = Some(generation);
            offer_clipboard(client);
        }
        let serial = client.next_serial();
        let mut body = Vec::new();
        push_u32(&mut body, serial);
        push_u32(&mut body, target.id);
        push_u32(&mut body, held.codes().count() as u32 * 4);
        for code in held.codes() {
            push_u32(&mut body, u32::from(code));
        }
        for keyboard in objects_with_role(client, ObjectRole::Keyboard) {
            queue_event(client, keyboard, WL_KEYBOARD_EVT_ENTER, &body);
        }
        queue_seat_modifiers(client, mods.0, mods.1, group);
        text_inputs_follow(client, Some(target.id));
        self.seat.keyboard = Some(target);
    }

    /// Takes the clients' requests to carry a window: only for the press the
    /// pointer is still held by, named by its serial.
    fn start_drags(&mut self) {
        for at in 0..self.clients.len() {
            let Some(request) = self.clients[at].drag_request.take() else {
                continue;
            };
            let tag = self.clients[at].tag;
            let Some(top) = self.clients[at]
                .toplevels
                .get(&request.toplevel_id)
                .copied()
            else {
                continue;
            };
            let (Some(press), Some(window)) = (self.seat.press, top.window) else {
                continue;
            };
            if press.surface.client != tag
                || press.serial != request.serial
                || !self.seat.pointer.held()
                || !top.visible
            {
                continue;
            }
            let Some(state) = crate::ui::compositor::client_window_state(window) else {
                continue;
            };
            // A tile has no edges to drag; carried by its title bar it
            // floats again, under the pointer where it was pressed.
            if state.maximized && request.edges.is_some() {
                continue;
            }
            dismiss_grabs(&mut self.clients[at]);
            // The window manager has the pointer until the button goes up.
            let mut events = Vec::new();
            self.seat.pointer.taken(&mut |e| events.push(e));
            self.tell_pointer(&events, crate::orchestrator::monotonic_ms());
            match request.edges {
                None => {
                    if state.maximized
                        && !crate::ui::compositor::set_window_tiled(window.id(), false)
                    {
                        continue;
                    }
                    if state.maximized
                        && let Some(float) = crate::ui::compositor::get_window_rect(window.id())
                    {
                        let (x, y) = crate::ui::window::client_frame::float_origin(
                            state.shown,
                            float,
                            press.at,
                        );
                        let _ = crate::ui::compositor::set_window_pos(window.id(), x, y);
                    }
                    self.seat.carried = true;
                    crate::ui::dispatch::carry_client_window(window.id());
                }
                Some(edges) => {
                    self.seat.edge_drag = Some(EdgeDrag {
                        window,
                        edges,
                        start: state.shown,
                        from: press.at,
                        released: None,
                        asked: None,
                    });
                    if let Some(top) = self.clients[at].toplevels.get_mut(&request.toplevel_id) {
                        top.resizing = true;
                        top.anchor = Some((state.shown, edges.left, edges.top));
                    }
                }
            }
        }
    }

    /// The button went up at `at`: the edges stay where they were carried
    /// to. Without a place, they stay where the window is.
    fn release_edges(&mut self, at: Option<(i32, i32)>) {
        if let Some(drag) = self.seat.edge_drag.as_mut()
            && drag.released.is_none()
        {
            drag.released = Some(at.unwrap_or(drag.from));
        }
    }

    /// Asks the client for the size its dragged edges give, one size at a
    /// time: the next one when it has drawn the last.
    fn service_edge_drag(&mut self, now_ms: u64) {
        let Some(mut drag) = self.seat.edge_drag else {
            return;
        };
        let toplevel = self.clients.iter().enumerate().find_map(|(at, c)| {
            c.toplevels
                .iter()
                .find(|(_, t)| t.window == Some(drag.window) && t.visible)
                .map(|(id, t)| (at, *id, *t))
        });
        let Some((at, id, top)) = toplevel else {
            self.seat.edge_drag = None;
            return;
        };
        let (x, y) = drag.released.unwrap_or_else(|| {
            let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
            (x as i32, y as i32)
        });
        let bounds = crate::ui::compositor::desktop_work_area()
            .unwrap_or_else(crate::ui::compositor::client_work_area);
        let frame = crate::ui::window::geometry::resized_frame(
            drag.start,
            drag.edges,
            x - drag.from.0,
            y - drag.from.1,
            bounds,
        );
        let size = crate::ui::window::client_frame::accepted_size(
            (frame.w, frame.h),
            top.min_size,
            top.max_size,
            (bounds.w, bounds.h),
        );
        let wanted = drag.asked.unwrap_or((drag.start.w, drag.start.h));
        if size != wanted {
            if let Some(asked) = crate::ui::window::configure::ConfigureSize::new(size.0, size.1)
                && queue_window_resize(
                    &mut self.clients,
                    drag.window.id(),
                    Some(drag.window),
                    asked,
                    now_ms,
                ) == WaylandResizeOutcome::Requested
            {
                drag.asked = Some(size);
            }
            self.seat.edge_drag = Some(drag);
            return;
        }
        self.seat.edge_drag = Some(drag);
        if drag.released.is_none() {
            return;
        }
        // The last size was asked for: when the client has drawn it, the
        // window is no longer held by its edges.
        let idle = self.clients[at]
            .surfaces
            .get(&top.wl_surface_id)
            .and_then(|s| self.clients[at].xdg_surfaces.get(&s.xdg_surface_id))
            .is_some_and(|xdg| {
                crate::ui::window::configure::resize_is_idle(
                    xdg.mapped_ready,
                    xdg.configured_serial,
                    xdg.acked_serial,
                )
            });
        if idle {
            if let Some(top) = self.clients[at].toplevels.get_mut(&id) {
                top.resizing = false;
                top.anchor = None;
            }
            self.seat.edge_drag = None;
        }
    }
}
