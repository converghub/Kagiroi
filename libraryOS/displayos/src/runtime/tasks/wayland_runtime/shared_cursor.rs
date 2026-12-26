#[derive(Clone, Copy)]
struct PointerEnter {
    surface: u32,
    serial: u32,
    xy: [i32; 2],
}
#[derive(Clone, Copy)]
struct CursorRequest {
    pointer: u32,
    surface: u32,
    hotspot: [i32; 2],
    applied: Option<(u32, u32)>,
    fallback: Option<(u32, u32)>,
}

fn shared_pointer_request(client: &mut WaylandClient, id: u32, opcode: u16, body: &[u8]) -> bool {
    if opcode == 1 {
        remove_object(client, id);
        return true;
    }
    if opcode != 0 || (cfg!(feature = "mac-graphics-workload") && !cfg!(feature = "dawn-virgl")) {
        return true;
    }
    let mut c = ParseCursor::new(body);
    let (Some(serial), Some(surface), Some(x), Some(y)) =
        (c.read_u32(), c.read_u32(), c.read_i32(), c.read_i32())
    else {
        return false;
    };
    if !client
        .pointer_focus
        .get(&id)
        .copied()
        .flatten()
        .is_some_and(|f| f.serial == serial)
    {
        return true;
    }
    if surface != 0 {
        if client
            .surfaces
            .get(&surface)
            .is_none_or(|s| s.xdg_surface_id != 0)
            || client.subsurface_roles.contains(&surface)
        {
            return false;
        }
        client.cursor_roles.insert(surface);
    }
    client.cursor_request = Some(CursorRequest {
        pointer: id,
        surface,
        hotspot: [x, y],
        applied: None,
        fallback: None,
    });
    true
}

#[cfg(feature = "mac-graphics-workload")]
fn service_shared_cursor(client: &mut WaylandClient, now: u64) {
    use crate::drivers::{framebuffer, virtio_gpu};
    if client.pointer_focus.is_empty() || !virtio_gpu::dawn_grains_available() {
        return;
    }
    let (x, y) = framebuffer::cursor_xy_px();
    let target = crate::ui::compositor::wayland_pointer_target(x as i32, y as i32).and_then(
        |(owner, x, y)| {
            let top = client
                .toplevels
                .values()
                .find(|t| t.window == Some(owner) && t.visible)?;
            Some((
                top.wl_surface_id,
                [x.saturating_mul(256), y.saturating_mul(256)],
            ))
        },
    );
    let mut after = 0;
    while let Some((&id, &old)) = client
        .pointer_focus
        .range((
            core::ops::Bound::Excluded(after),
            core::ops::Bound::Unbounded,
        ))
        .next()
    {
        after = id;
        if old.map(|f| f.surface) != target.map(|v| v.0) {
            if let Some(old) = old {
                let serial = client.next_serial();
                let mut event = Vec::new();
                push_u32(&mut event, serial);
                push_u32(&mut event, old.surface);
                queue_event(client, id, 1, &event);
                if client.cursor_request.is_some_and(|r| r.pointer == id) {
                    client.cursor_request = None;
                    virtio_gpu::restore_cursor(client.tag);
                }
            }
            let new = target.map(|(surface, xy)| {
                let serial = client.next_serial();
                let mut event = Vec::new();
                push_u32(&mut event, serial);
                push_u32(&mut event, surface);
                push_i32(&mut event, xy[0]);
                push_i32(&mut event, xy[1]);
                queue_event(client, id, 0, &event);
                PointerEnter {
                    surface,
                    serial,
                    xy,
                }
            });
            client.pointer_focus.insert(id, new);
        } else if let (Some(mut focus), Some((_, xy))) = (old, target) {
            if xy != focus.xy {
                let mut event = Vec::new();
                push_u32(&mut event, now as u32);
                push_i32(&mut event, xy[0]);
                push_i32(&mut event, xy[1]);
                queue_event(client, id, 2, &event);
                focus.xy = xy;
                client.pointer_focus.insert(id, Some(focus));
            }
        }
    }
    if target.is_some() {
        import_shared_cursor(client);
    }
}

/// The pointer left the client: its image is the desktop's again.
#[cfg(not(feature = "mac-graphics-workload"))]
fn forget_client_cursor(client: &mut WaylandClient) {
    if client.cursor_request.take().is_some() {
        crate::drivers::virtio_gpu::restore_cursor(client.tag);
        crate::drivers::framebuffer::cursor_set_client(None);
    }
}

/// The desktop's own image shows for now: the client's comes back with the
/// next `show_client_cursor`.
#[cfg(not(feature = "mac-graphics-workload"))]
fn set_client_cursor_aside(client: &mut WaylandClient) {
    if let Some(request) = client.cursor_request.as_mut()
        && request.applied.take().is_some()
    {
        crate::drivers::virtio_gpu::restore_cursor(client.tag);
        crate::drivers::framebuffer::cursor_set_client(None);
    }
}

/// Shows the image the client asked for while the pointer is on it: on the
/// GPU from its own pages, on the CPU from a copy of them.
#[cfg(not(feature = "mac-graphics-workload"))]
fn show_client_cursor(client: &mut WaylandClient) {
    if crate::drivers::virtio_gpu::dawn_grains_available() {
        import_shared_cursor(client);
        return;
    }
    let Some(r) = client.cursor_request else {
        return;
    };
    let key = match client.surfaces.get(&r.surface) {
        Some(s) => (s.commit_count, s.current_buffer),
        None => (0, 0),
    };
    if r.applied == Some(key) {
        return;
    }
    let image = match r.surface {
        0 => Some(crate::drivers::framebuffer::cursor_art::CursorImage {
            w: 1,
            h: 1,
            hot: (0, 0),
            px: alloc::vec![0],
        }),
        surface => {
            let hotspot = cursor_hotspot_px(client, &r);
            copy_client_cursor(client, surface, hotspot)
        }
    };
    crate::drivers::framebuffer::cursor_set_client(image.map(alloc::sync::Arc::new));
    if let Some(request) = client.cursor_request.as_mut() {
        request.applied = Some(key);
    }
}

/// The image a client's cursor surface shows. An image larger than the place
/// kept for what lies under the pointer is not shown: the desktop's own is.
#[cfg(not(feature = "mac-graphics-workload"))]
fn copy_client_cursor(
    client: &mut WaylandClient,
    surface: u32,
    hotspot: [i32; 2],
) -> Option<crate::drivers::framebuffer::cursor_art::CursorImage> {
    let buffer = surface_current_buffer_id(client.surfaces.get(&surface)?)?;
    let b = client.buffers.get(&buffer).copied()?;
    let most = crate::drivers::framebuffer::CURSOR_SAVE_MAX as i32;
    if !(1..=most).contains(&b.width) || !(1..=most).contains(&b.height) {
        return None;
    }
    let pool = client.shm_pools.get_mut(&b.pool_id)?;
    if !ensure_shm_pool_mapped(pool)
        || b.byte_end()
            .is_none_or(|end| end > pool.size.max(0) as usize || end > pool.map_len)
    {
        return None;
    }
    let base = pool.map_addr.checked_add(b.offset as usize)?;
    let (w, h) = (b.width as usize, b.height as usize);
    let opaque = if b.format == WL_SHM_FORMAT_XRGB8888 {
        0xff00_0000
    } else {
        0
    };
    let mut px = alloc::vec::Vec::new();
    px.try_reserve_exact(w * h).ok()?;
    for y in 0..h {
        for x in 0..w {
            // The rows lie within the mapped pool: `byte_end` was checked.
            let pixel = unsafe {
                core::ptr::read_volatile((base + y * b.stride as usize + x * 4) as *const u32)
            };
            px.push(pixel | opaque);
        }
    }
    Some(crate::drivers::framebuffer::cursor_art::CursorImage {
        w,
        h,
        hot: (
            hotspot[0].clamp(0, b.width - 1) as usize,
            hotspot[1].clamp(0, b.height - 1) as usize,
        ),
        px,
    })
}

fn import_shared_cursor(client: &mut WaylandClient) {
    use crate::drivers::virtio_gpu;
    let Some(r) = client.cursor_request else {
        return;
    };
    if r.surface == 0 {
        if r.applied.is_none()
            || !virtio_gpu::client_cursor().is_some_and(|c| c.owner == client.tag)
        {
            virtio_gpu::hide_client_cursor(client.tag);
            client.cursor_request.as_mut().unwrap().applied = Some((0, 0));
        }
        return;
    }
    let Some(s) = client.surfaces.get(&r.surface) else {
        return;
    };
    let key = (s.commit_count, s.current_buffer);
    if r.fallback == Some(key) {
        return;
    }
    let reuse = r.applied == Some(key)
        && virtio_gpu::client_cursor().is_some_and(|c| c.owner == client.tag);
    if reuse && !virtio_gpu::cursor_needs_reference() {
        return;
    }
    let Some(buffer) = surface_current_buffer_id(s) else {
        virtio_gpu::hide_client_cursor(client.tag);
        client.cursor_request.as_mut().unwrap().applied = Some(key);
        return;
    };
    let Some(b) = client.buffers.get(&buffer).copied() else {
        return;
    };
    if !(1..=64).contains(&b.width) || !(1..=64).contains(&b.height) {
        virtio_gpu::restore_cursor(client.tag);
        client.cursor_request.as_mut().unwrap().fallback = Some(key);
        return;
    }
    let Some(pool) = client.shm_pools.get_mut(&b.pool_id) else {
        return;
    };
    if !ensure_shm_pool_mapped(pool)
        || b.byte_end()
            .is_none_or(|end| end > pool.size.max(0) as usize || end > pool.map_len)
    {
        virtio_gpu::restore_cursor(client.tag);
        client.cursor_request.as_mut().unwrap().fallback = Some(key);
        return;
    }
    let Some(base) = pool.map_addr.checked_add(b.offset as usize) else {
        return;
    };
    let source = abi::klog2::DawnSurfaceCommit {
        session: wayland_ladder_session_id(client),
        window_generation: 0,
        commit: u64::from(key.0),
        client: client.tag,
        surface: r.surface,
        configure_serial: 0,
        buffer,
    };
    match virtio_gpu::import_client_cursor(
        source,
        cursor_hotspot_px(client, &r),
        [b.width as u32, b.height as u32],
        b.format == WL_SHM_FORMAT_XRGB8888,
        base,
        b.stride as u32,
        reuse,
    ) {
        virtio_gpu::CursorImport::Ready => {
            client.cursor_request.as_mut().unwrap().applied = Some(key)
        }
        virtio_gpu::CursorImport::Retry => {}
        virtio_gpu::CursorImport::Unavailable => {
            virtio_gpu::restore_cursor(client.tag);
            client.cursor_request.as_mut().unwrap().fallback = Some(key);
        }
    }
}
