// The windows of clients beyond their first buffer: what part of a buffer is
// the window, where it opens, its states, its requests and its popups.

const WL_REGION_DESTROY: u16 = 0;
const WL_REGION_ADD: u16 = 1;
const WL_REGION_SUBTRACT: u16 = 2;

const XDG_POSITIONER_DESTROY: u16 = 0;
const XDG_POSITIONER_SET_SIZE: u16 = 1;
const XDG_POSITIONER_SET_ANCHOR_RECT: u16 = 2;
const XDG_POSITIONER_SET_ANCHOR: u16 = 3;
const XDG_POSITIONER_SET_GRAVITY: u16 = 4;
const XDG_POSITIONER_SET_CONSTRAINT_ADJUSTMENT: u16 = 5;
const XDG_POSITIONER_SET_OFFSET: u16 = 6;

const XDG_POPUP_DESTROY: u16 = 0;
const XDG_POPUP_GRAB: u16 = 1;
const XDG_POPUP_REPOSITION: u16 = 2;
const XDG_POPUP_EVT_CONFIGURE: u16 = 0;
const XDG_POPUP_EVT_DONE: u16 = 1;
const XDG_POPUP_EVT_REPOSITIONED: u16 = 2;

const XDG_TOPLEVEL_SET_PARENT: u16 = 1;
const XDG_TOPLEVEL_MOVE: u16 = 5;
const XDG_TOPLEVEL_RESIZE: u16 = 6;
const XDG_TOPLEVEL_SET_MAX_SIZE: u16 = 7;
const XDG_TOPLEVEL_SET_MIN_SIZE: u16 = 8;
const XDG_TOPLEVEL_SET_MAXIMIZED: u16 = 9;
const XDG_TOPLEVEL_UNSET_MAXIMIZED: u16 = 10;
const XDG_TOPLEVEL_SET_FULLSCREEN: u16 = 11;
const XDG_TOPLEVEL_UNSET_FULLSCREEN: u16 = 12;
const XDG_TOPLEVEL_SET_MINIMIZED: u16 = 13;
const XDG_TOPLEVEL_EVT_CONFIGURE_BOUNDS: u16 = 2;
const XDG_TOPLEVEL_EVT_WM_CAPABILITIES: u16 = 3;
const WM_CAPABILITY_MAXIMIZE: u32 = 2;
const WM_CAPABILITY_MINIMIZE: u32 = 4;

/// A client asks the window manager to carry its window (`move`), or edges
/// of it (`resize`), for the press it names.
#[derive(Clone, Copy)]
struct DragRequest {
    toplevel_id: u32,
    serial: u32,
    edges: Option<crate::ui::window::geometry::FrameEdges>,
}

fn rect_around(a: Option<Rect>, b: Rect) -> Rect {
    let Some(a) = a else {
        return b;
    };
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: a.x
            .saturating_add(a.w)
            .max(b.x.saturating_add(b.w))
            .saturating_sub(x),
        h: a.y
            .saturating_add(a.h)
            .max(b.y.saturating_add(b.h))
            .saturating_sub(y),
    }
}

fn read_rect(body: &[u8]) -> Option<Rect> {
    let mut c = ParseCursor::new(body);
    Some(Rect {
        x: c.read_i32()?,
        y: c.read_i32()?,
        w: c.read_i32()?,
        h: c.read_i32()?,
    })
}

fn read_pair(body: &[u8]) -> Option<(i32, i32)> {
    let mut c = ParseCursor::new(body);
    Some((c.read_i32()?, c.read_i32()?))
}

/// A region is kept as the rectangle around what was added to it.
fn handle_region_request(client: &mut WaylandClient, id: u32, opcode: u16, body: &[u8]) -> bool {
    match opcode {
        WL_REGION_DESTROY => {
            remove_object(client, id);
            queue_delete_id(client, 1, id);
            true
        }
        WL_REGION_ADD => {
            let Some(rect) = read_rect(body) else {
                return false;
            };
            if rect.w > 0 && rect.h > 0 {
                let region = client.regions.entry(id).or_insert(None);
                *region = Some(rect_around(*region, rect));
            }
            true
        }
        // What is cut out of a region leaves the rectangle around it as it is.
        WL_REGION_SUBTRACT => true,
        _ => true,
    }
}

fn handle_positioner_request(
    client: &mut WaylandClient,
    id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    if opcode == XDG_POSITIONER_DESTROY {
        remove_object(client, id);
        queue_delete_id(client, 1, id);
        return true;
    }
    let Some(p) = client.positioners.get_mut(&id) else {
        return true;
    };
    match opcode {
        XDG_POSITIONER_SET_SIZE => match read_pair(body) {
            Some(size) if size.0 > 0 && size.1 > 0 => p.size = size,
            _ => return false,
        },
        XDG_POSITIONER_SET_ANCHOR_RECT => match read_rect(body) {
            Some(r) if r.w >= 0 && r.h >= 0 => {
                p.anchor_rect = crate::ui::window::popup_place::Rect0 {
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                };
            }
            _ => return false,
        },
        XDG_POSITIONER_SET_ANCHOR
        | XDG_POSITIONER_SET_GRAVITY
        | XDG_POSITIONER_SET_CONSTRAINT_ADJUSTMENT => {
            let Some(value) = read_u32_at(body, 0) else {
                return false;
            };
            match opcode {
                XDG_POSITIONER_SET_ANCHOR => p.anchor = value,
                XDG_POSITIONER_SET_GRAVITY => p.gravity = value,
                _ => p.adjust = value,
            }
        }
        XDG_POSITIONER_SET_OFFSET => match read_pair(body) {
            Some(offset) => p.offset = offset,
            None => return false,
        },
        // Reactive placement and the parent's coming size change nothing
        // here: a popup goes when its window moves or changes size.
        _ => {}
    }
    true
}

/// The window of an `xdg_surface`: a toplevel's, or a popup's.
fn window_of_xdg_surface(
    client: &WaylandClient,
    xdg_surface_id: u32,
) -> Option<crate::ui::window::ownership::WindowLease> {
    let xdg = client.xdg_surfaces.get(&xdg_surface_id)?;
    if xdg.popup_id != 0 {
        return client.popups.get(&xdg.popup_id)?.window;
    }
    client.toplevels.get(&xdg.toplevel_id)?.window
}

/// Where a popup of `parent` goes, from the top left of its window.
fn place_popup(
    client: &WaylandClient,
    parent: u32,
    positioner: crate::ui::window::popup_place::Positioner,
) -> Rect {
    let at = window_of_xdg_surface(client, parent)
        .and_then(crate::ui::compositor::client_window_state)
        .map_or((0, 0), |w| (w.shown.x, w.shown.y));
    let (w, h) = crate::drivers::framebuffer::fb_size()
        .map_or((i32::MAX / 2, i32::MAX / 2), |(w, h)| (w as i32, h as i32));
    positioner.place(Rect {
        x: -at.0,
        y: -at.1,
        w,
        h,
    })
}

fn create_popup(client: &mut WaylandClient, xdg_surface_id: u32, body: &[u8]) -> bool {
    let mut cur = ParseCursor::new(body);
    let (Some(popup_id), Some(parent), Some(positioner_id)) =
        (cur.read_u32(), cur.read_u32(), cur.read_u32())
    else {
        return false;
    };
    let Some(wl_surface_id) = client
        .xdg_surfaces
        .get(&xdg_surface_id)
        .filter(|xdg| xdg.toplevel_id == 0 && xdg.popup_id == 0)
        .map(|xdg| xdg.wl_surface_id)
    else {
        return false;
    };
    let Some(positioner) = client
        .positioners
        .get(&positioner_id)
        .copied()
        .filter(|p| p.complete())
    else {
        return false;
    };
    if popup_id == 0
        || client.objects.contains_key(&popup_id)
        || parent == xdg_surface_id
        || !client
            .xdg_surfaces
            .get(&parent)
            .is_some_and(|xdg| xdg.toplevel_id != 0 || xdg.popup_id != 0)
    {
        return false;
    }
    // The rules count in the units of the window the popup belongs to.
    let positioner = xdg_surface_units(client, parent).positioner(positioner);
    let place = place_popup(client, parent, positioner);
    // Without a free window the popup is dismissed at its first commit.
    let window = allocate_window(client.tag, popup_id);
    client.objects.insert(popup_id, ObjectRole::Popup);
    client.popups.insert(
        popup_id,
        PopupState {
            window,
            wl_surface_id,
            parent,
            positioner,
            place,
            grab: false,
            done: false,
            visible: false,
        },
    );
    if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
        xdg.popup_id = popup_id;
    }
    true
}

fn handle_popup_request(
    client: &mut WaylandClient,
    now_ms: u64,
    popup_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        XDG_POPUP_DESTROY => {
            remove_object(client, popup_id);
            queue_delete_id(client, 1, popup_id);
            true
        }
        XDG_POPUP_GRAB => {
            if let Some(popup) = client.popups.get_mut(&popup_id) {
                popup.grab = true;
            }
            true
        }
        XDG_POPUP_REPOSITION => {
            let mut cur = ParseCursor::new(body);
            let (Some(positioner_id), Some(token)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            let Some(positioner) = client
                .positioners
                .get(&positioner_id)
                .copied()
                .filter(|p| p.complete())
            else {
                return false;
            };
            let Some((parent, wl_surface_id)) = client
                .popups
                .get(&popup_id)
                .map(|p| (p.parent, p.wl_surface_id))
            else {
                return true;
            };
            let positioner = xdg_surface_units(client, parent).positioner(positioner);
            let place = place_popup(client, parent, positioner);
            if let Some(popup) = client.popups.get_mut(&popup_id) {
                popup.positioner = positioner;
                popup.place = place;
            }
            let mut event = Vec::new();
            push_u32(&mut event, token);
            queue_event(client, popup_id, XDG_POPUP_EVT_REPOSITIONED, &event);
            let xdg_surface_id = client
                .surfaces
                .get(&wl_surface_id)
                .map_or(0, |s| s.xdg_surface_id);
            let _ = queue_xdg_configure_pair(client, now_ms, xdg_surface_id, 0, false);
            true
        }
        _ => true,
    }
}

fn queue_xdg_popup_configure(client: &mut WaylandClient, popup_id: u32) {
    let Some((place, parent)) = client.popups.get(&popup_id).map(|p| (p.place, p.parent)) else {
        return;
    };
    let mut event = Vec::new();
    for value in xdg_surface_units(client, parent).place(place) {
        push_i32(&mut event, value);
    }
    queue_event(client, popup_id, XDG_POPUP_EVT_CONFIGURE, &event);
}

/// Dismisses the popup `popup_id` and what it opened, the topmost first: the
/// client is told, and they are off the screen at once.
fn dismiss_popup(client: &mut WaylandClient, popup_id: u32) {
    let Some(popup) = client
        .popups
        .get_mut(&popup_id)
        .filter(|popup| !popup.done)
        .map(|popup| {
            popup.done = true;
            popup.visible = false;
            *popup
        })
    else {
        return;
    };
    let xdg_surface_id = client
        .surfaces
        .get(&popup.wl_surface_id)
        .map_or(0, |s| s.xdg_surface_id);
    let children: Vec<u32> = client
        .popups
        .iter()
        .filter(|(id, p)| **id != popup_id && p.parent == xdg_surface_id && xdg_surface_id != 0)
        .map(|(id, _)| *id)
        .collect();
    for child in children {
        dismiss_popup(client, child);
    }
    if let Some(window) = popup.window {
        let _ = crate::ui::compositor::set_window_visible(window.id(), false);
    }
    queue_event(client, popup_id, XDG_POPUP_EVT_DONE, &[]);
}

/// Dismisses every popup of the client that took the input.
fn dismiss_grabs(client: &mut WaylandClient) {
    let grabs: Vec<u32> = client
        .popups
        .iter()
        .filter(|(_, p)| p.grab && !p.done)
        .map(|(id, _)| *id)
        .collect();
    for popup in grabs {
        dismiss_popup(client, popup);
    }
}

/// The popup that has the input of the window `xdg_surface_id`: the one that
/// was opened last of those that took it.
fn grabbing_popup(client: &WaylandClient, xdg_surface_id: u32) -> Option<PopupState> {
    let mut at = xdg_surface_id;
    let mut top = None;
    for _ in 0..client.popups.len() {
        let Some(next) = client
            .popups
            .values()
            .find(|p| p.grab && p.visible && !p.done && p.parent == at)
        else {
            break;
        };
        top = Some(*next);
        at = client
            .surfaces
            .get(&next.wl_surface_id)
            .map_or(0, |s| s.xdg_surface_id);
    }
    top
}

/// A popup's commit: it is shown with its first buffer after its configure
/// was acknowledged, above every window, and goes when its buffer does.
fn ensure_popup_window(client: &mut WaylandClient, popup_id: u32, mapped: bool) -> bool {
    let Some(popup) = client.popups.get(&popup_id).copied() else {
        return false;
    };
    if popup.done {
        return false;
    }
    let Some(window) = popup.window else {
        if mapped {
            dismiss_popup(client, popup_id);
        }
        return false;
    };
    if !mapped {
        if popup.visible {
            let _ = crate::ui::compositor::set_window_visible(window.id(), false);
            crate::ui::compositor::clear_external_surface(window.id());
            if let Some(p) = client.popups.get_mut(&popup_id) {
                p.visible = false;
            }
        }
        return true;
    }
    if popup.visible {
        return true;
    }
    let parent = window_of_xdg_surface(client, popup.parent).and_then(|lease| {
        crate::ui::compositor::client_window_state(lease)
            .filter(|w| w.visible)
            .map(|w| (lease, w.shown))
    });
    let Some((parent, shown)) = parent else {
        dismiss_popup(client, popup_id);
        return false;
    };
    let rect = Rect {
        x: shown.x + popup.place.x,
        y: shown.y + popup.place.y,
        w: popup.place.w,
        h: popup.place.h,
    };
    if !crate::ui::compositor::open_client_popup(window, parent, rect) {
        dismiss_popup(client, popup_id);
        return false;
    }
    if let Some(p) = client.popups.get_mut(&popup_id) {
        p.visible = true;
    }
    true
}

/// The size of the window a surface draws now, without its margin.
fn visible_size_of(client: &WaylandClient, wl_surface_id: u32) -> Option<(i32, i32)> {
    let surface = client.surfaces.get(&wl_surface_id)?;
    let buffer = client.buffers.get(&surface_current_buffer_id(surface)?)?;
    let geometry = client
        .xdg_surfaces
        .get(&surface.xdg_surface_id)
        .and_then(|xdg| xdg.geometry);
    let (width, height) = shown_buffer_size(surface, buffer);
    Some(
        crate::ui::window::client_frame::ClientFrame::of(width, height, geometry, None)
            .visible_size(),
    )
}

/// Where a window opens: over the window it belongs to, or in the middle of
/// the work area, a step further for each window that already stands there.
fn opening_rect(client: &WaylandClient, toplevel_id: u32) -> Rect {
    use crate::ui::{compositor, window::client_frame::opening_origin};
    let Some(top) = client.toplevels.get(&toplevel_id) else {
        return compositor::client_work_area();
    };
    let size =
        visible_size_of(client, top.wl_surface_id).unwrap_or((WAYLAND_WINDOW_W, WAYLAND_WINDOW_H));
    // A panel opens in its card in the side column, or where the panel's
    // gone client left its window (`ui::window::panel_dock`).
    let app_id = client.app_id_label();
    if crate::ui::window::panel_dock::is_panel_app_id(app_id)
        && let Some(body) = crate::ui::window::panel_dock::place(
            app_id,
            match effective_toplevel_window_title(client.tag, toplevel_id) {
                WAYLAND_TITLE => "",
                title => title,
            },
            size.1,
            crate::orchestrator::monotonic_ms(),
        )
    {
        return Rect {
            x: body.x,
            y: body.y,
            w: size.0,
            h: size.1,
        };
    }
    let over = client
        .toplevels
        .get(&top.parent)
        .filter(|p| p.visible)
        .and_then(|p| compositor::client_window_state(p.window?))
        .map(|w| w.shown)
        .filter(|r| r.w >= size.0 && r.h >= size.1);
    let (area, step) = match over {
        Some(parent) => (parent, 0),
        None => {
            let area = compositor::client_work_area();
            (area, compositor::opening_step(area, size, top.window_id()))
        }
    };
    let (x, y) = opening_origin(area, size, step);
    Rect {
        x,
        y,
        w: size.0,
        h: size.1,
    }
}

fn mapped_buffer(client: &mut WaylandClient, buffer_id: u32) -> Option<crate::ui::surface::ExternalSurfaceRef> {
    let buf = *client.buffers.get(&buffer_id)?;
    let pool = client.shm_pools.get_mut(&buf.pool_id)?;
    let end = buf.byte_end()?;
    if !ensure_shm_pool_mapped(pool) || end > pool.map_len || end > pool.size.max(0) as usize {
        return None;
    }
    Some(crate::ui::surface::ExternalSurfaceRef {
        pixels: pool.map_addr.checked_add(buf.offset as usize)? as *const u32,
        stride: buf.stride / 4, w: buf.width, h: buf.height,
        opaque: buf.format == WL_SHM_FORMAT_XRGB8888,
    })
}

fn copy_buffer_pixels(view: crate::ui::surface::ExternalSurfaceRef) -> Option<subsurfaces::Pixels> {
    let width = usize::try_from(view.w).ok()?;
    let height = usize::try_from(view.h).ok()?;
    let stride = usize::try_from(view.stride).ok()?;
    let len = height.checked_sub(1)?.checked_mul(stride)?.checked_add(width)?;
    // mapped_buffer validated the precise last row and holds the pool in this client.
    let rows = unsafe { core::slice::from_raw_parts(view.pixels, len) };
    subsurfaces::Pixels::copy(width, height, stride, rows, view.opaque)
}

fn copy_surface_pixels(client: &mut WaylandClient, surface: u32) -> Option<subsurfaces::Pixels> {
    copy_buffer_pixels(surface_view(client, surface)?)
}

/// Shows the buffer a surface has: on the window of its toplevel or popup,
/// with the place and the frame the client gave it, in one step.
/// False when the compositor did not take it.
fn show_surface_buffer(
    client: &mut WaylandClient,
    wl_surface_id: u32,
    opening: Option<Rect>,
) -> bool {
    use crate::ui::compositor::{self, ClientCommit, ClientPlace};
    let Some(surface) = client.surfaces.get(&wl_surface_id).copied() else {
        return false;
    };
    let Some(xdg) = client.xdg_surfaces.get(&surface.xdg_surface_id).copied() else {
        return false;
    };
    let Some(window) = window_of_xdg_surface(client, surface.xdg_surface_id) else {
        return false;
    };
    let Some(buffer_id) = surface_current_buffer_id(&surface) else {
        return false;
    };
    let Some(mut view) = surface_view(client, wl_surface_id) else { return false };
    let mut geometry = xdg.geometry;
    let mut input = surface.input;
    let mut composite = None;
    let has_children = client.subsurface_roles.has_children(wl_surface_id);
    // A rootful nested display (e.g. Xwayland) may acknowledge a fit
    // configure but keep its output-sized backing. Limit the *view* for
    // both rendering and hit testing. Leave the original stride, buffer
    // size and configure negotiation intact. Never crop a popup or shadow.
    let nested = !has_children
        && geometry.is_none()
        && input.is_none()
        && surface.source.is_none()
        && surface.destination.is_none()
        && !surface.fractional
        && surface.buffer_scale <= 1
        && xdg.popup_id == 0
        && client.app_id_label().is_empty()
        && client.toplevels.get(&xdg.toplevel_id).is_some_and(|t| {
            t.parent == 0 && t.min_size == (0, 0) && t.max_size == (0, 0)
        })
        && effective_toplevel_window_title(client.tag, xdg.toplevel_id) == WAYLAND_TITLE;
    if let Some(top) = client.toplevels.get_mut(&xdg.toplevel_id) {
        if !nested || opening.is_some() {
            top.legacy_view = Default::default();
        }
        if nested {
            let version = client.resource_versions.get(&xdg.toplevel_id).copied().unwrap_or(0);
            let output = if !client.scale.is_one() && client.scale_objects.iter().any(|(id, _)| {
                client.objects.get(id) == Some(&ObjectRole::XdgOutput)
            }) {
                client_scale::logical_output_size(client.scale, display_pixels())
            } else {
                display_pixels()
            };
            let source = top.legacy_view.crop(
                version,
                (view.w, view.h),
                output,
                compositor::client_work_area,
            );
            view = cropped(view, source);
        }
    }
    if has_children {
        let layers = client.subsurface_roles.layers(wl_surface_id);
        if layers.iter().any(|l| l.pixels.is_some()) {
            let Ok(width) = usize::try_from(view.w) else { return false };
            let Ok(height) = usize::try_from(view.h) else { return false };
            let Some((pixels, left, top)) = subsurfaces::compose((width, height), &layers, || copy_buffer_pixels(view)) else { return false };
            let shifted = |mut rect: Rect| {
                rect.x = rect.x.saturating_sub(left);
                rect.y = rect.y.saturating_sub(top);
                rect
            };
            geometry = geometry.map(shifted);
            input = input.map(shifted);
            view = crate::ui::surface::ExternalSurfaceRef {
                pixels: pixels.as_slice().as_ptr(), stride: pixels.width as i32,
                w: pixels.width as i32, h: pixels.height as i32, opaque: pixels.known_opaque(),
            };
            composite = Some(pixels);
        }
    }
    let settled = xdg.acked_serial != 0 && xdg.configured_serial == xdg.acked_serial;
    let place = if let Some(popup) = client.popups.get(&xdg.popup_id) {
        let parent = window_of_xdg_surface(client, popup.parent)
            .and_then(compositor::client_window_state)
            .map(|w| w.shown);
        match parent {
            Some(at) => ClientPlace::At(at.x + popup.place.x, at.y + popup.place.y),
            None => ClientPlace::Keep,
        }
    } else if let Some(at) = opening {
        ClientPlace::At(at.x, at.y)
    } else {
        match client
            .toplevels
            .get(&xdg.toplevel_id)
            .and_then(|t| t.anchor)
        {
            Some((start, left, top)) => ClientPlace::Anchored { start, left, top },
            None => ClientPlace::Keep,
        }
    };
    let provenance =
        (cfg!(feature = "dawn-virgl") && settled).then(|| abi::klog2::DawnSurfaceCommit {
            session: wayland_ladder_session_id(client),
            window_generation: window.generation(),
            commit: client.commit_total,
            client: client.tag,
            surface: wl_surface_id,
            configure_serial: xdg.acked_serial,
            buffer: buffer_id,
        });
    let shown = compositor::commit_client_window(
        window,
        ClientCommit {
            surface: view,
            frame: crate::ui::window::client_frame::ClientFrame::of(view.w, view.h, geometry, input),
            damage: match (composite.as_deref(), client.composed_frames.get(&wl_surface_id)) {
                (Some(next), Some(previous)) => next.damage_since(previous).map(|(x, y, w, h)| Rect {
                    x: x as i32, y: y as i32, w: w as i32, h: h as i32,
                }),
                (None, None) => surface.pending_damage,
                _ => None,
            },
            settled,
            place,
            provenance,
        },
    );
    if shown {
        if let Some(owner) = composite { client.composed_frames.insert(wl_surface_id, owner); }
        else { client.composed_frames.remove(&wl_surface_id); }
    }
    if let Some(surface) = client.surfaces.get_mut(&wl_surface_id) {
        surface.pending_damage = None;
    }
    shown
}

/// What the next configure of a window tells the client beside its size.
fn toplevel_states(
    client: &WaylandClient,
    toplevel_id: u32,
) -> crate::ui::window::configure::ConfigureStates {
    use crate::ui::window::configure::ConfigureStates;
    let Some(top) = client.toplevels.get(&toplevel_id) else {
        return ConfigureStates::default();
    };
    match top
        .window
        .filter(|_| top.visible)
        .and_then(crate::ui::compositor::client_window_state)
    {
        Some(w) => ConfigureStates {
            activated: w.focused && w.visible,
            maximized: w.maximized,
            resizing: top.resizing,
        },
        // A window that is not shown yet gets the keyboard when it is: drawn
        // without it, its first frame would change again at once.
        None => ConfigureStates {
            activated: true,
            ..Default::default()
        },
    }
}

/// Sends a window its states when they changed since the last configure, or
/// when a request of it wants an answer, once the last configure was
/// acknowledged and drawn.
fn service_toplevel_states(client: &mut WaylandClient, now_ms: u64) {
    use crate::ui::window::configure::{ConfigureSize, resize_is_idle};
    let ids: heapless::Vec<u32, 8> = client
        .toplevels
        .iter()
        .filter(|(_, top)| top.visible)
        .map(|(id, _)| *id)
        .take(8)
        .collect();
    for id in ids {
        let states = toplevel_states(client, id);
        let Some(top) = client.toplevels.get(&id).copied() else {
            continue;
        };
        if states == top.sent_states && !top.answer && top.fit.is_none() {
            continue;
        }
        let Some(window) = top.window else {
            continue;
        };
        // The size a tile or a float was asked for goes out first, with the
        // states.
        if crate::ui::compositor::pending_tile_configures()
            .iter()
            .any(|(lease, _)| *lease == window)
        {
            continue;
        }
        let xdg_surface_id = client
            .surfaces
            .get(&top.wl_surface_id)
            .map_or(0, |s| s.xdg_surface_id);
        let idle = client.xdg_surfaces.get(&xdg_surface_id).is_some_and(|xdg| {
            resize_is_idle(
                top.visible && xdg.mapped_ready,
                xdg.configured_serial,
                xdg.acked_serial,
            )
        });
        if !idle {
            continue;
        }
        let visible = visible_size_of(client, top.wl_surface_id);
        if let Some(top) = client.toplevels.get_mut(&id) {
            let fit = top.fit.take();
            if !states.maximized {
                let shown = visible.and_then(|(w, h)| ConfigureSize::new(w, h));
                top.configure_size = fit.or(shown);
            }
        }
        let _ = queue_xdg_configure_pair(client, now_ms, xdg_surface_id, id, false);
    }
}

/// How large a new window may be, and what the window manager does for it.
/// Sent once, before its first configure.
fn queue_toplevel_bounds(client: &mut WaylandClient, toplevel_id: u32) {
    let version = client.resource_versions.get(&toplevel_id).copied().unwrap_or(1);
    if version >= 4 {
        let area = crate::ui::compositor::client_work_area();
        let units = client
            .toplevels
            .get(&toplevel_id)
            .map_or(SurfaceUnits::PIXELS, |top| surface_units(client, top.wl_surface_id));
        let mut event = Vec::new();
        push_i32(&mut event, units.within(area.w));
        push_i32(&mut event, units.within(area.h));
        queue_event(
            client,
            toplevel_id,
            XDG_TOPLEVEL_EVT_CONFIGURE_BOUNDS,
            &event,
        );
    }
    if version >= 5 {
        let mut event = Vec::new();
        push_u32(&mut event, 8);
        push_u32(&mut event, WM_CAPABILITY_MAXIMIZE);
        push_u32(&mut event, WM_CAPABILITY_MINIMIZE);
        queue_event(
            client,
            toplevel_id,
            XDG_TOPLEVEL_EVT_WM_CAPABILITIES,
            &event,
        );
    }
}

/// What a client asks of the window manager for one of its windows.
fn handle_toplevel_window_request(
    client: &mut WaylandClient,
    toplevel_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    use crate::ui::{compositor, window::geometry::FrameEdges};
    let Some(top) = client.toplevels.get(&toplevel_id).copied() else {
        return true;
    };
    match opcode {
        XDG_TOPLEVEL_SET_PARENT => {
            let parent = read_u32_at(body, 0).unwrap_or(0);
            if let Some(top) = client.toplevels.get_mut(&toplevel_id) {
                top.parent = parent;
            }
            tell_parent(client, toplevel_id);
        }
        XDG_TOPLEVEL_MOVE | XDG_TOPLEVEL_RESIZE => {
            let mut cur = ParseCursor::new(body);
            let (Some(_seat), Some(serial)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            let edges = if opcode == XDG_TOPLEVEL_RESIZE {
                let Some(code) = cur.read_u32() else {
                    return false;
                };
                let edges = FrameEdges {
                    top: code & 1 != 0,
                    bottom: code & 2 != 0,
                    left: code & 4 != 0,
                    right: code & 8 != 0,
                };
                if code > 10 || !edges.any() {
                    return true;
                }
                Some(edges)
            } else {
                None
            };
            client.drag_request = Some(DragRequest {
                toplevel_id,
                serial,
                edges,
            });
        }
        XDG_TOPLEVEL_SET_MAX_SIZE | XDG_TOPLEVEL_SET_MIN_SIZE => {
            let Some(size) = read_pair(body).filter(|s| s.0 >= 0 && s.1 >= 0) else {
                return false;
            };
            let size = surface_units(client, top.wl_surface_id).pair_px(size);
            if let Some(top) = client.toplevels.get_mut(&toplevel_id) {
                if opcode == XDG_TOPLEVEL_SET_MAX_SIZE {
                    top.max_size = size;
                } else {
                    top.min_size = size;
                }
            }
        }
        XDG_TOPLEVEL_SET_MAXIMIZED | XDG_TOPLEVEL_UNSET_MAXIMIZED => {
            let maximize = opcode == XDG_TOPLEVEL_SET_MAXIMIZED;
            if top.visible {
                dismiss_grabs(client);
                let _ = compositor::set_window_tiled(top.window_id(), maximize);
            }
            if let Some(top) = client.toplevels.get_mut(&toplevel_id) {
                top.answer = true;
                top.maximize = maximize && !top.visible;
            }
        }
        // The shell's bars stay where they are: the window keeps the states
        // it has, and is told so.
        XDG_TOPLEVEL_SET_FULLSCREEN | XDG_TOPLEVEL_UNSET_FULLSCREEN => {
            if let Some(top) = client.toplevels.get_mut(&toplevel_id) {
                top.answer = true;
            }
        }
        XDG_TOPLEVEL_SET_MINIMIZED => {
            if let Some(window) = top.window.filter(|_| top.visible) {
                dismiss_grabs(client);
                compositor::minimize_client_window(window);
            }
        }
        // There is no window menu.
        _ => {}
    }
    true
}

/// Tells the compositor which window a shown window is a dialog of.
fn tell_parent(client: &WaylandClient, toplevel_id: u32) {
    let Some(top) = client.toplevels.get(&toplevel_id).filter(|t| t.visible) else {
        return;
    };
    let parent = client
        .toplevels
        .get(&top.parent)
        .filter(|parent| parent.visible)
        .and_then(|parent| parent.window);
    if let Some(window) = top.window {
        crate::ui::compositor::set_client_parent(window, parent);
    }
}

/// What a window that just opened still needs: the work area it asked to be
/// maximized to, or a size that fits it.
fn settle_opened_window(client: &mut WaylandClient, toplevel_id: u32, opened: Rect) {
    tell_parent(client, toplevel_id);
    let area = crate::ui::compositor::client_work_area();
    let Some(top) = client.toplevels.get_mut(&toplevel_id) else {
        return;
    };
    if opened.w > area.w || opened.h > area.h {
        let (w, h) = crate::ui::window::client_frame::accepted_size(
            (opened.w, opened.h),
            top.min_size,
            top.max_size,
            (area.w, area.h),
        );
        if (w, h) != (opened.w, opened.h) {
            top.fit = crate::ui::window::configure::ConfigureSize::new(w, h);
        }
    }
    if core::mem::take(&mut top.maximize) {
        let _ = crate::ui::compositor::set_window_tiled(top.window_id(), true);
    }
}

/// Sends a deferred frame callback no sooner than one frame after its commit:
/// answered at once, an animating client would draw as fast as it can.
const CLIENT_FRAME_MS: u64 = 16;
