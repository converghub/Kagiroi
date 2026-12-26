// The display's scale on the wire: the globals a display with a scale adds,
// the objects of them, and where a client's units become device pixels. The
// arithmetic is `ui::window::client_scale`, which says how a surface counts.
// At scale one none of the globals here is advertised, `buffer_scale` is not
// looked at, and every conversion is the identity.

use crate::ui::window::client_scale::{self, SurfaceUnits, ViewportSource};

/// The scale this image was built for (`run --scale`).
const DISPLAY_SCALE: libos_common::display_scale::DisplayScale =
    libos_common::build_display_scale!();

const WL_SURFACE_SET_BUFFER_SCALE: u16 = 8;

const SCALE_OBJECT_DESTROY: u16 = 0;
const WP_VIEWPORTER_GET_VIEWPORT: u16 = 1;
const WP_VIEWPORT_SET_SOURCE: u16 = 1;
const WP_VIEWPORT_SET_DESTINATION: u16 = 2;
const WP_FRACTIONAL_SCALE_MANAGER_GET: u16 = 1;
const WP_FRACTIONAL_SCALE_EVT_PREFERRED_SCALE: u16 = 0;
const ZXDG_OUTPUT_MANAGER_GET_XDG_OUTPUT: u16 = 1;
const ZXDG_OUTPUT_EVT_LOGICAL_POSITION: u16 = 0;
const ZXDG_OUTPUT_EVT_LOGICAL_SIZE: u16 = 1;
const ZXDG_OUTPUT_EVT_DONE: u16 = 2;

/// The globals a display with a scale adds to the fixed ones: how a client
/// hears the scale, how it says the size of a surface whose buffer has more
/// pixels than units, and the size of the output in units.
const SCALE_GLOBALS: [(u32, &str, u32); 3] = [
    (WAYLAND_GLOBAL_VIEWPORTER, WAYLAND_IFACE_VIEWPORTER, 1),
    (
        WAYLAND_GLOBAL_FRACTIONAL_SCALE_MANAGER,
        WAYLAND_IFACE_FRACTIONAL_SCALE_MANAGER,
        1,
    ),
    (
        WAYLAND_GLOBAL_XDG_OUTPUT_MANAGER,
        WAYLAND_IFACE_XDG_OUTPUT_MANAGER,
        3,
    ),
];

fn units_of(scale: libos_common::display_scale::DisplayScale, surface: &SurfaceState) -> SurfaceUnits {
    SurfaceUnits::of(scale, surface.fractional, surface.buffer_scale)
}

/// How a surface of the client counts.
fn surface_units(client: &WaylandClient, wl_surface_id: u32) -> SurfaceUnits {
    client
        .surfaces
        .get(&wl_surface_id)
        .map_or(SurfaceUnits::PIXELS, |surface| units_of(client.scale, surface))
}

/// How the surface an `xdg_surface` belongs to counts.
fn xdg_surface_units(client: &WaylandClient, xdg_surface_id: u32) -> SurfaceUnits {
    client
        .xdg_surfaces
        .get(&xdg_surface_id)
        .map_or(SurfaceUnits::PIXELS, |xdg| surface_units(client, xdg.wl_surface_id))
}

/// The part of a buffer its surface shows (`wp_viewport.set_source`).
fn cropped(
    view: crate::ui::surface::ExternalSurfaceRef,
    source: Option<Rect>,
) -> crate::ui::surface::ExternalSurfaceRef {
    let part = client_scale::shown_part(view.w, view.h, source);
    if (part.x, part.y, part.w, part.h) == (0, 0, view.w, view.h) {
        return view;
    }
    crate::ui::surface::ExternalSurfaceRef {
        // Inside the rows `mapped_buffer` checked.
        pixels: unsafe {
            view.pixels
                .add(part.y as usize * view.stride.max(0) as usize + part.x as usize)
        },
        w: part.w,
        h: part.h,
        ..view
    }
}

/// What a surface shows of its current buffer.
fn surface_view(
    client: &mut WaylandClient,
    wl_surface_id: u32,
) -> Option<crate::ui::surface::ExternalSurfaceRef> {
    let surface = client.surfaces.get(&wl_surface_id).copied()?;
    let view = mapped_buffer(client, surface_current_buffer_id(&surface)?)?;
    Some(cropped(view, surface.source))
}

/// The pixels a surface shows: its buffer's, or the part of it it names.
fn shown_buffer_size(surface: &SurfaceState, buffer: &BufferState) -> (i32, i32) {
    let part = client_scale::shown_part(buffer.width, buffer.height, surface.source);
    (part.w, part.h)
}

/// What a commit makes current of the surface's own scale and viewport.
/// Returns how it counts from now on.
fn latch_surface_scale(
    scale: libos_common::display_scale::DisplayScale,
    surface: &mut SurfaceState,
) -> SurfaceUnits {
    if let Some(buffer_scale) = surface.pending_buffer_scale.take() {
        surface.buffer_scale = buffer_scale;
    }
    if let Some(source) = surface.pending_source.take() {
        surface.source = source;
    }
    if let Some(destination) = surface.pending_destination.take() {
        surface.destination = destination;
    }
    units_of(scale, surface)
}

/// `wl_surface.set_buffer_scale`.
fn set_buffer_scale(client: &mut WaylandClient, wl_surface_id: u32, body: &[u8]) -> bool {
    let Some(scale) = ParseCursor::new(body).read_i32() else {
        return false;
    };
    if scale < 1 {
        return false;
    }
    // At scale one the output says one and what a client sets is not used.
    if !client.scale.is_one()
        && let Some(surface) = client.surfaces.get_mut(&wl_surface_id)
    {
        surface.pending_buffer_scale = Some(scale);
    }
    true
}

fn handle_viewporter_request(client: &mut WaylandClient, id: u32, opcode: u16, body: &[u8]) -> bool {
    match opcode {
        SCALE_OBJECT_DESTROY => {
            remove_object(client, id);
            queue_delete_id(client, 1, id);
            true
        }
        WP_VIEWPORTER_GET_VIEWPORT => {
            let mut cur = ParseCursor::new(body);
            let (Some(viewport), Some(surface)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            if viewport == 0
                || client.objects.contains_key(&viewport)
                || !client.surfaces.contains_key(&surface)
                || client.scale_objects.iter().any(|(id, s)| {
                    *s == surface && client.objects.get(id) == Some(&ObjectRole::Viewport)
                })
            {
                return false;
            }
            client.objects.insert(viewport, ObjectRole::Viewport);
            client.scale_objects.insert(viewport, surface);
            true
        }
        _ => true,
    }
}

fn handle_viewport_request(client: &mut WaylandClient, id: u32, opcode: u16, body: &[u8]) -> bool {
    let surface_id = client.scale_objects.get(&id).copied().unwrap_or(0);
    match opcode {
        SCALE_OBJECT_DESTROY => {
            // The surface is whole again with its next commit.
            if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                surface.pending_source = Some(None);
                surface.pending_destination = Some(None);
            }
            remove_object(client, id);
            queue_delete_id(client, 1, id);
            true
        }
        WP_VIEWPORT_SET_SOURCE => {
            let Some(fixed) = read_rect(body) else {
                return false;
            };
            let Some(surface) = client.surfaces.get_mut(&surface_id) else {
                return true;
            };
            let buffer_scale = surface.pending_buffer_scale.unwrap_or(surface.buffer_scale);
            surface.pending_source = Some(match client_scale::viewport_source(fixed, buffer_scale) {
                ViewportSource::Whole => None,
                ViewportSource::Part(part) => Some(part),
                ViewportSource::Invalid => return false,
            });
            true
        }
        WP_VIEWPORT_SET_DESTINATION => {
            let Some((w, h)) = read_pair(body) else {
                return false;
            };
            let destination = if (w, h) == (-1, -1) {
                None
            } else if w <= 0 || h <= 0 {
                return false;
            } else {
                Some((w, h))
            };
            if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                surface.pending_destination = Some(destination);
            }
            true
        }
        _ => true,
    }
}

fn handle_fractional_scale_manager_request(
    client: &mut WaylandClient,
    id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        SCALE_OBJECT_DESTROY => {
            remove_object(client, id);
            queue_delete_id(client, 1, id);
            true
        }
        WP_FRACTIONAL_SCALE_MANAGER_GET => {
            let mut cur = ParseCursor::new(body);
            let (Some(object), Some(surface_id)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            if object == 0 || client.objects.contains_key(&object) {
                return false;
            }
            let Some(surface) = client.surfaces.get_mut(&surface_id) else {
                return false;
            };
            if surface.fractional {
                return false;
            }
            surface.fractional = true;
            client.objects.insert(object, ObjectRole::FractionalScale);
            client.scale_objects.insert(object, surface_id);
            queue_preferred_scale(client, object);
            true
        }
        _ => true,
    }
}

/// The scale a surface draws best at: the display's, in 120ths.
fn queue_preferred_scale(client: &mut WaylandClient, object: u32) {
    let mut event = Vec::new();
    event.extend_from_slice(&client_scale::preferred_scale_payload(client.scale));
    queue_event(client, object, WP_FRACTIONAL_SCALE_EVT_PREFERRED_SCALE, &event);
}

fn handle_fractional_scale_request(client: &mut WaylandClient, id: u32, opcode: u16) -> bool {
    if opcode == SCALE_OBJECT_DESTROY {
        // A surface that follows the scale goes on being counted that way:
        // its buffers and its viewport already are.
        remove_object(client, id);
        queue_delete_id(client, 1, id);
    }
    true
}

fn handle_xdg_output_manager_request(
    client: &mut WaylandClient,
    id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        SCALE_OBJECT_DESTROY => {
            remove_object(client, id);
            queue_delete_id(client, 1, id);
            true
        }
        ZXDG_OUTPUT_MANAGER_GET_XDG_OUTPUT => {
            let mut cur = ParseCursor::new(body);
            let (Some(object), Some(output)) = (cur.read_u32(), cur.read_u32()) else {
                return false;
            };
            if object == 0
                || client.objects.contains_key(&object)
                || client.objects.get(&output) != Some(&ObjectRole::Output)
            {
                return false;
            }
            let version = client.resource_versions.get(&id).copied().unwrap_or(1);
            client.objects.insert(object, ObjectRole::XdgOutput);
            client.resource_versions.insert(object, version);
            client.scale_objects.insert(object, output);
            queue_xdg_output_state(client, object);
            true
        }
        _ => true,
    }
}

fn handle_xdg_output_request(client: &mut WaylandClient, id: u32, opcode: u16) -> bool {
    if opcode == SCALE_OBJECT_DESTROY {
        remove_object(client, id);
        queue_delete_id(client, 1, id);
    }
    true
}

/// The output as a client lays windows out on it: at the origin, as many
/// units as the display holds at its scale.
fn queue_xdg_output_state(client: &mut WaylandClient, object: u32) {
    let (w, h) = client_scale::logical_output_size(client.scale, display_pixels());
    let mut position = Vec::new();
    push_i32(&mut position, 0);
    push_i32(&mut position, 0);
    queue_event(client, object, ZXDG_OUTPUT_EVT_LOGICAL_POSITION, &position);
    let mut size = Vec::new();
    push_i32(&mut size, w);
    push_i32(&mut size, h);
    queue_event(client, object, ZXDG_OUTPUT_EVT_LOGICAL_SIZE, &size);
    // From its third version on the output's own `done` ends the change.
    let version = client.resource_versions.get(&object).copied().unwrap_or(1);
    let output = client.scale_objects.get(&object).copied().unwrap_or(0);
    if version < 3 {
        queue_event(client, object, ZXDG_OUTPUT_EVT_DONE, &[]);
    } else if client.resource_versions.get(&output).copied().unwrap_or(1) >= 2 {
        queue_event(client, output, WL_OUTPUT_EVT_DONE, &[]);
    }
}

/// The display's size in device pixels.
fn display_pixels() -> (i32, i32) {
    crate::drivers::framebuffer::fb_size()
        .and_then(|(w, h)| Some((i32::try_from(w).ok()?, i32::try_from(h).ok()?)))
        .filter(|size| size.0 > 0 && size.1 > 0)
        .unwrap_or((WAYLAND_OUTPUT_W, WAYLAND_OUTPUT_H))
}

/// A pointer position on a surface, as the client hears it.
fn pointer_fixed(client: &WaylandClient, wl_surface_id: u32, px: i32) -> i32 {
    surface_units(client, wl_surface_id).fixed(px)
}

/// Where a client's cursor image has its point, in the image's pixels.
fn cursor_hotspot_px(client: &WaylandClient, request: &CursorRequest) -> [i32; 2] {
    let (x, y) = surface_units(client, request.surface).pair_px((request.hotspot[0], request.hotspot[1]));
    [x, y]
}
