// Window atlas ownership is confined to the admitted frame. Client pointers are
// borrowed under WINS until their transfer or CPU reference read completes.
fn stage_window_scene<'a>(
    windows: impl Iterator<Item = &'a Window>,
    projected: &[ProjectedWindow],
    layers: &[gpu_composite::CompositeLayer],
    damage: &[ClipRect],
    full: bool,
    focused: Option<u16>,
    reserved_y: i32,
) -> bool {
    use crate::drivers::virtio_gpu::{self, MAX_WINDOW_QUADS, TextureRegion, WindowQuad};
    let clock = crate::ui::runtime::rdtsc();
    let mut items = heapless::Vec::<(&Window, ProjectedWindow), MAX_WINDOW_QUADS>::new();
    // The windows on their way, as this frame has them. Until all of them
    // stand, no window is held against what its client drew: that reads the
    // screen back, and takes longer than a frame has.
    let rises = windows_rising().then(|| RISES.lock().clone());
    let mut fits = true;
    let mut ink = None;
    let terminal = crate::ui::terminal::retained_cells()
        .filter(|_| !crate::ui::terminal::surface_held() && !virtio_gpu::dawn_boot_active());
    let mut cells = None;
    for w in windows {
        if let Some((id, area, origin)) = terminal.filter(|(id, _, _)| *id == w.id) {
            let cr = w.client_rect();
            let x = cr.x + area.x as i32;
            let y = cr.y + area.y as i32;
            // Only a terminal in a window of its own, fully visible and
            // unscaled, owns this texture view. Inside the shell its text
            // stays on the shell's surface: the light then falls through
            // the ground of the text as it falls through the card around
            // it, where an opaque view of its own stood out of the card.
            if !window_is_initial_dawn_workspace(w)
                && area.x + area.w <= cr.w.max(0) as usize
                && area.y + area.h <= cr.h.max(0) as usize
                && y + area.h as i32 <= reserved_y
                && projected.iter().any(|p| {
                    p.id == id
                        && p.rect.x == w.rect.x
                        && p.rect.y == w.rect.y
                        && p.rect.w == w.rect.w
                        && p.rect.h == w.rect.h
                })
            {
                cells = Some((id, [x, y, area.w as i32, area.h as i32], origin));
            }
        }
        if window_is_initial_dawn_workspace(w) {
            ink = window::shell_ink_frame(w);
            if let Some(rises) = &rises
                && let Some(frame) = ink.as_mut()
                && frame.passage.is_none()
                && frame.reference.is_none()
            {
                let shell = w.client_rect();
                rises.draw((shell.x, shell.y), &mut frame.trail);
            }
            // A software crossing must composite the desktop in one layer.
            fits &= !window::shell_crossing_space() || ink.as_ref().is_some_and(|f|f.passage.is_some());
            continue;
        }

        let Some(p) = projected.iter().find(|p| p.id == w.id) else {
            fits = false;
            break;
        };
        if items.push((w, *p)).is_err() {
            fits = false;
            break;
        }
    }
    // Stable insertion order also covers equal scene depths without allocation.
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && items[j - 1].1.layer_z > items[j].1.layer_z {
            items.swap(j - 1, j);
            j -= 1;
        }
    }
    // Use the recent-input clock before borrowing the DMA atlas. No extra
    // clock reads on the ordinary desktop and no new cursor visibility state.
    let pointer_recent = ink.as_ref().is_none_or(|frame| {
        !frame.cinema
            || crate::ui::runtime::pointer_recent(crate::orchestrator::monotonic_ms(), 900)
    });
    let mut cell_view = false;
    let mut carry_staged_in = 0u16;
    let carry_staged = &mut carry_staged_in;
    let staged = virtio_gpu::stage_dawn_windows(|atlas, width, height, stride, previous, quads, published, upload| {
        let sample = cfg!(any(feature="dawn-virgl-motion",feature="dawn-virgl-shared"))
            || rises.is_none() && items.iter().any(|(w,_)|w.wayland_commit.is_some_and(|c|
                !published.iter().flatten().any(|p|p.same_configure(c))));
        if !fits {
            return None;
        }
        let mut changed: Option<ClipRect> = None;
        let mut mark = |r: ClipRect| {
            changed = Some(changed.map_or(r, |p| {
                let x = p.x.min(r.x);
                let y = p.y.min(r.y);
                ClipRect {
                    x,
                    y,
                    w: (p.x + p.w).max(r.x + r.w) - x,
                    h: (p.y + p.h).max(r.y + r.h) - y,
                }
            }));
        };
        // The atlas can hold several shelves of windows. Leave the rows
        // reserved for overlays and the client cursor until those are staged.
        let screen_rows = framebuffer::fb_size().map_or(height, |(_, rows)| rows as usize);
        let overlay_rows = height.saturating_sub(if height >= screen_rows + 64 { 64 } else { 0 });
        let mut shelf = AtlasShelf {
            x: 0,
            y: 0,
            row_h: 0,
            width,
            limit: virtio_gpu::window_atlas_rows(screen_rows, height).min(overlay_rows),
        };
        // One scratch scanline for the whole list. Screen damage can touch
        // many overlapping clients whose actual tile pixels never changed.
        let mut row = alloc::vec::Vec::new();
        for (index, (w, p)) in items.iter().enumerate() {
            // A client's buffer may reach past the window it draws.
            let drawn = if w.has_server_chrome() {
                p.rect
            } else {
                w.client_rect_for(p.rect)
            };
            let rect = window::Rect {
                h: drawn.h.min(reserved_y - drawn.y),
                ..drawn
            };
            if rect.w <= 0 || rect.h <= 0 {
                return None;
            }
            let tile = shelf.place(rect.w as usize, rect.h as usize)?;
            let own = rises.as_ref().and_then(|rises| rises.window(w.id));
            let leaving = own.is_some_and(|own| own.of == crate::ui::shell::ShellRiseOfV1::Away);
            let screen = ClipRect {
                x: rect.x,
                y: rect.y,
                w: rect.w,
                h: rect.h,
            };
            let mut quad = WindowQuad {
                shared: None,
                client_layer: None,
                wayland_commit: w
                    .ext
                    .filter(|ext| {
                        layers.iter().any(|l| {
                            l.win_id == w.id
                                && l.ptr == ext.pixels
                                && l.stride_px == ext.stride as usize
                        })
                    })
                    .and(w.wayland_commit)
                    .filter(|c| {
                        w.owner
                            .is_some_and(|l| l.generation() == c.window_generation)
                    }),
                hold_witness: false,
                id: w.id,
                rect: [rect.x, rect.y, rect.w, rect.h],
                atlas: tile,
                cell_row_origin: 0,
                radius: window::window_corner_radius(rect).max(0) as u32,
                // One that goes into the dock keeps the look it had.
                focused: focused == Some(w.id) || leaving && own.is_some_and(|own| own.front),
                server_frame: w.has_server_chrome(),
                slice: [0; 3],
                pose: rises
                    .as_ref()
                    .and_then(|rises| rises.pose(w.id, shell_rect(p.rect)))
                    .map(|pose| quad_pose(pose, p.rect, [rect.x, rect.y, rect.w, rect.h])),
            };
            // Preserve the commit for matching the atlas while the quad
            // travels. A fade, a moving window, or an unpublished surface
            // in a moving scene must wait for a stable frame for its witness.
            quad.hold_witness = quad.wayland_commit.is_some_and(|c| {
                !w.visible || ink.as_ref().is_some_and(|f| f.passage.is_some())
                    || rises.is_some()
                        && (own.is_some() || !published.iter().flatten().any(|p| p.same_configure(c)))
            });
            // A matching commit authenticates this borrowed Wayland mapping.
            // Other layers, including decoration, keep their ordinary atlas.
            if let Some(ext)=w.ext.filter(|_| quad.wayland_commit.is_some()) {
                if let Some(layer)=layers.iter().find(|l| l.win_id==w.id && l.ptr==ext.pixels
                    && l.stride_px==ext.stride as usize && l.opacity_u8==255
                    && l.dst_w==ext.w && l.dst_h==ext.h && l.alpha_mode<=2) {
                    if layers.iter().filter(|l| l.win_id == w.id).count() == 1 {
                        quad.client_layer = Some(([
                            layer.dst_x - rect.x,
                            layer.dst_y - rect.y,
                            layer.dst_w,
                            layer.dst_h,
                        ], layer.alpha_mode, layer.stride_px));
                    }
                    let client=ClipRect {x:layer.dst_x,y:layer.dst_y,w:layer.dst_w,h:layer.dst_h};
                    let bounds=ClipRect{x:rect.x,y:rect.y,w:rect.w,h:rect.h};
                    if let Some(commit) = quad.visible_commit()
                        && let Some(r)=intersect_clip(client,bounds) {
                        let local=[r.x-rect.x,r.y-rect.y,r.w,r.h];
                        let view=virtio_gpu::SharedView{rect:local,alpha_mode:layer.alpha_mode,slot:index};
                        let reuse=previous.iter().find(|q|q.id==w.id).is_some_and(|q| q.wayland_commit==quad.wayland_commit
                            && q.atlas==tile && q.shared==Some(view));
                        let offset=(r.y-client.y) as usize*layer.stride_px+(r.x-client.x) as usize;
                        if upload(virtio_gpu::SharedSurfaceUpload {key:commit,
                            source:layer.ptr.wrapping_add(offset) as usize,stride:layer.stride_px as u32*4,slot:index,
                            dst:TextureRegion{x:tile[0]+local[0] as u32,y:tile[1]+local[1] as u32,width:r.w as u32,height:r.h as u32}
                        }, reuse, sample) {quad.shared=Some(view);}
                    }
                }
            }
            quads[index] = quad;
            // A tile holds the window as it looks, wherever it stands: a
            // quad that is the same but for its place keeps its tile, and
            // is drawn again only where the content changed (`damage` is
            // the content damage), where the window stands now or where it
            // stood when the tile was drawn.
            let kept = previous.iter().find(|old| {
                WindowQuad {
                    wayland_commit: quad.wayland_commit,
                    hold_witness: quad.hold_witness,
                    rect: [quad.rect[0], quad.rect[1], old.rect[2], old.rect[3]],
                    pose: quad.pose,
                    ..**old
                } == quad
            });
            // A focus change may require repainting a tile without changing
            // its texels. Compare those bytes too, but only in a resident,
            // non-shared slot of exactly the same size.
            let resident = kept.is_some() || previous.iter().any(|old|
                old.atlas == tile && old.slice == [0; 3] && old.shared.is_none()
                    && old.rect[2..] == quad.rect[2..]);
            let dirty = match kept {
                // Nothing draws in a window that goes into the dock.
                Some(_) if leaving => None,
                _ if full => Some(screen),
                None => Some(screen),
                Some(old) => {
                    let was = ClipRect {
                        x: old.rect[0],
                        y: old.rect[1],
                        ..screen
                    };
                    let (dx, dy) = (screen.x - was.x, screen.y - was.y);
                    damage
                        .iter()
                        .flat_map(|r| {
                            [
                                intersect_clip(*r, screen),
                                intersect_clip(*r, was).map(|c| ClipRect {
                                    x: c.x + dx,
                                    y: c.y + dy,
                                    ..c
                                }),
                            ]
                        })
                        .flatten()
                        .reduce(|a, b| {
                        let x = a.x.min(b.x);
                        let y = a.y.min(b.y);
                        ClipRect {
                            x,
                            y,
                            w: (a.x + a.w).max(b.x + b.w) - x,
                            h: (a.y + a.h).max(b.y + b.h) - y,
                        }
                    })
                }
            };
            let Some(mut dirty) = dirty else { continue };
            if kept.is_some_and(|old| quad.keeps_client(old)) {
                // A client-side frame lives in that same buffer. The server
                // can still change the title independently of a Wayland commit.
                if !quad.server_frame {
                    continue;
                }
                dirty.h = dirty.h.min(rect.y + TITLE_BAR_H + 1 - dirty.y);
                if dirty.h <= 0 {
                    continue;
                }
            }
            let tile_offset = |sx: i32, sy: i32| {
                (tile[1] as usize + (sy - rect.y) as usize) * stride
                    + tile[0] as usize
                    + (sx - rect.x) as usize
            };
            // The window's border is this ground where nothing else is drawn;
            // the shader takes its color from the tile's left edge.
            let ground = if quad.server_frame {
                window::window_border_pixel(quad.focused)
            } else {
                0
            };
            let title = if quad.server_frame && dirty.y < rect.y + TITLE_BAR_H + 1 {
                Some(window::window_title_pixels(w, rect, quad.focused)?)
            } else {
                None
            };
            let span = dirty.w as usize;
            row.clear();
            row.try_reserve(span).ok()?;
            row.resize(span, ground);
            for sy in dirty.y..dirty.y + dirty.h {
                row.fill(ground);
                for layer in layers.iter().filter(|layer| layer.win_id == w.id) {
                    if quad.shared.is_some() && w.ext.is_some_and(|e| {
                        layer.ptr == e.pixels && layer.stride_px == e.stride as usize
                    }) {
                        continue;
                    }
                    let bounds = ClipRect {
                        x: layer.dst_x,
                        y: layer.dst_y,
                        w: layer.dst_w,
                        h: layer.dst_h,
                    };
                    let Some(r) = intersect_clip(ClipRect { y: sy, h: 1, ..dirty }, bounds) else {
                        continue;
                    };
                    if layer.ptr.is_null()
                        || layer.stride_px < layer.src_w
                        || r.x - bounds.x + r.w > layer.src_w as i32
                        || r.y - bounds.y + r.h > layer.src_h as i32
                    {
                        return None;
                    }
                    let src = (sy - bounds.y) as usize * layer.stride_px + (r.x - bounds.x) as usize;
                    let dst = (r.x - dirty.x) as usize;
                    let source =
                        unsafe { core::slice::from_raw_parts(layer.ptr.add(src), r.w as usize) };
                    let dest = &mut row[dst..dst + r.w as usize];
                    if quad.client_layer.is_some()
                        && ground == 0
                        && layer.alpha_mode == GspAlphaMode::Premult as u32
                        && layer.opacity_u8 == 255
                    {
                        // A single premultiplied layer over transparent black
                        // is already exactly the BGRA texel the shader needs.
                        dest.copy_from_slice(source);
                    } else if layer.alpha_mode == GspAlphaMode::None as u32 && layer.opacity_u8 == 255 {
                        for (d, s) in dest.iter_mut().zip(source) {
                            *d = *s | 0xff00_0000;
                        }
                    } else {
                        for (d, s) in dest.iter_mut().zip(source) {
                            *d = window_texel_over(*s, *d, layer.alpha_mode, layer.opacity_u8);
                        }
                    }
                }
                if let Some((bar, strip)) = &title
                    && let Some(r) = intersect_clip(
                        ClipRect { y: sy, h: 1, ..dirty },
                        ClipRect { x: bar.x, y: bar.y, w: bar.w, h: bar.h },
                    )
                {
                    let src = ((sy - bar.y) * bar.w + r.x - bar.x) as usize;
                    let dst = (r.x - dirty.x) as usize;
                    row[dst..dst + r.w as usize].copy_from_slice(&strip[src..src + r.w as usize]);
                }
                let dst = tile_offset(dirty.x, sy);
                let Some(changed) = virtio_gpu::stage_atlas_row(
                    &mut atlas[dst..dst + span], &row, resident,
                ) else {
                    continue;
                };
                mark(ClipRect {
                    x: tile[0] as i32 + dirty.x - rect.x + changed.start as i32,
                    y: tile[1] as i32 + sy - rect.y,
                    w: changed.len() as i32,
                    h: 1,
                });
            }
        }
        let mut n = items.len();
        if let Some((id, rect, origin)) = cells {
            if n < quads.len() {
                if let Some(tile) = shelf.place(rect[2] as usize, rect[3] as usize) {
                    let previous = previous
                        .iter()
                        .find(|q| q.id == virtio_gpu::TERMINAL_CELLS_ID);
                    let new_tile =
                        previous.is_none_or(|q| q.atlas != tile || q.rect[2..] != rect[2..]);
                    let copied = crate::ui::terminal::copy_cells(
                        atlas,
                        stride,
                        tile,
                        rect[2] as usize,
                        rect[3] as usize,
                        new_tile,
                        |r| {
                            mark(ClipRect {
                                x: r.x as i32,
                                y: r.y as i32,
                                w: r.w as i32,
                                h: r.h as i32,
                            })
                        },
                    );
                    if copied.is_some() {
                        // Right above the terminal's own window.
                        let at = quads[..n].iter().position(|q| q.id == id)? + 1;
                        quads.copy_within(at..n, at + 1);
                        quads[at] = WindowQuad {
                            wayland_commit: None, hold_witness: false, client_layer: None, shared: None,
                            id: virtio_gpu::TERMINAL_CELLS_ID,
                            rect,
                            atlas: tile,
                            radius: 0,
                            cell_row_origin: origin as u32,
                            server_frame: false,
                            focused: false,
                            slice: [0; 3],
                            // The text goes with its window.
                            pose: items.iter().find(|(w, _)| w.id == id).and_then(|(_, p)| {
                                let pose = rises.as_ref()?.pose(id, shell_rect(p.rect))?;
                                Some(quad_pose(pose, p.rect, rect))
                            }),
                        };
                        n += 1;
                        cell_view = true;
                    }
                }
            }
        }
        if let Some(rises) = &rises {
            let mut ids = heapless::Vec::<u16, MAX_WINDOW_QUADS>::new();
            ids.extend(items.iter().map(|(w, _)| w.id));
            stage_closed_windows(rises, &ids, &mut shelf, quads, &mut n, previous);
        }
        if n > 0 || ink.is_some() || virtio_gpu::dawn_boot_active() {
            // What the pointer carries over the shell lies over the windows
            // and under the cursor, with room kept for the cursor's tile.
            shelf.limit = overlay_rows;
            let cursor_room = match virtio_gpu::client_cursor() {
                Some(cursor) if cursor.size[0] != 0 => 0,
                _ => framebuffer::cursor_sprite().map_or(0, |(_, _, image)| image.w.max(image.h)),
            };
            *carry_staged = stage_carry_pieces(atlas, stride, &mut shelf, quads, &mut n, previous, cursor_room, &mut mark);
            if let Some(cursor)=virtio_gpu::client_cursor() {
                if cursor.size[0]!=0 {
                    if n==quads.len() {return None;}
                    let (cx,cy)=framebuffer::cursor_xy_px();
                    let [w,h]=cursor.size.map(|v|v as i32);
                    let q=WindowQuad {wayland_commit:None,hold_witness:false,client_layer:None,id:virtio_gpu::SHARED_CURSOR_ID,
                        shared:Some(virtio_gpu::SharedView {rect:[0,0,w,h],alpha_mode:if cursor.opaque{0}else{1},slot:MAX_WINDOW_QUADS}),
                        rect:[(cx as i32).saturating_sub(cursor.hotspot[0]),(cy as i32).saturating_sub(cursor.hotspot[1]),w,h],
                        atlas:cursor.tile,radius:0,cell_row_origin:0,server_frame:false,focused:false,slice:[0;3],pose:None};
                    if previous.get(n).is_none_or(|p|p.id!=q.id || p.rect[2..]!=q.rect[2..] || p.atlas!=q.atlas) {
                        for y in cursor.tile[1] as usize..cursor.tile[1] as usize+h as usize {
                            atlas[y*stride..y*stride+w as usize].fill(0);
                        }
                        mark(ClipRect {x:0,y:cursor.tile[1] as i32,w,h});
                    }
                    quads[n]=q; n+=1;
                }
            } else if !ink.as_ref().is_some_and(|frame| {
                virtio_gpu::omit_idle_sprite(
                    frame.cinema,
                    frame.passage.is_none() && frame.world.is_some() && frame.scene.is_some(),
                    n,
                    pointer_recent,
                    crate::ui::runtime::last_pointer_pack() as u8,
                )
            }) && let Some((ox, oy, image)) = framebuffer::cursor_sprite() {
                if n == quads.len() {
                    return None;
                }
                let (w, h) = (image.w, image.h);
                let tile = shelf.place(w, h)?;
                let q = WindowQuad {
                    wayland_commit: None, hold_witness: false, client_layer: None, shared: None,
                    id: virtio_gpu::SOFT_CURSOR_ID,
                    rect: [ox, oy, w as i32, h as i32],
                    atlas: tile,
                    radius: 0,
                    cell_row_origin: 0,
                    server_frame: false,
                    focused: false,
                    slice: [0; 3],
                    pose: None,
                };
                quads[n] = q;
                // The tile is written again for another image (a shape, a
                // size or a look), or another place in the atlas.
                let mut written = CURSOR_TILE.lock();
                let kept = written
                    .as_ref()
                    .is_some_and(|(drawn, at)| alloc::sync::Arc::ptr_eq(drawn, &image) && *at == tile)
                    && previous.get(n).is_some_and(|prev| {
                        prev.id == q.id && prev.atlas == tile && prev.rect[2..] == q.rect[2..]
                    });
                if !kept {
                    for py in 0..h {
                        for px in 0..w {
                            atlas[(py + tile[1] as usize) * stride + tile[0] as usize + px] =
                                image.pixel(px, py);
                        }
                    }
                    mark(ClipRect {
                        x: tile[0] as i32,
                        y: tile[1] as i32,
                        w: w as i32,
                        h: h as i32,
                    });
                    *written = Some((image, tile));
                }
                n += 1;
            }
        }
        if let Some(r) = changed {
            note_work(WORK_ATLAS_BYTES, WORK_DRAG_ATLAS_BYTES, (r.w.max(0) as u64) * (r.h.max(0) as u64) * 4);
        }
        let change = changed.map(|r| TextureRegion {
            x: r.x as u32,
            y: r.y as u32,
            width: r.w as u32,
            height: r.h as u32,
        });
        Some((n, change))
    });
    virtio_gpu::set_dawn_ink(ink.filter(|_| staged));
    crate::ui::terminal::cells_submitted(staged && cell_view);
    CARRY_IN_SCENE.store(if staged { carry_staged_in } else { 0 }, AtomicOrdering::Release);
    if cfg!(any(feature = "dawn-virgl-motion", feature="dawn-virgl-shared")) && let Some((w, placement)) = items.iter().find(|(w,_)|w.ext.is_some()) {
        use core::sync::atomic::{AtomicU32, Ordering};
        static SAMPLES: AtomicU32 = AtomicU32::new(0);
        if SAMPLES.fetch_add(1, Ordering::Relaxed) < 8 {
            let ext=w.ext.unwrap();
            let matches = layers.iter().any(|l| l.win_id == w.id && l.ptr == ext.pixels && l.stride_px == ext.stride as usize);
            crate::trace::klog2::emit_app_effect_observed(clock, 0x4457_0002, u32::from(staged),
                u32::from(w.id), u32::from(matches) | (u32::from(w.wayland_commit.is_some()) << 1));
            crate::serial_println!("[Dawn][surface] staging win={} identified={} staged={} count={} x={} y={} w={} h={} source={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                w.id,w.wayland_commit.is_some(),staged,items.len(),placement.rect.x,placement.rect.y,placement.rect.w,placement.rect.h,layers.iter().any(|l|l.win_id==w.id && l.ptr==ext.pixels && l.stride_px==ext.stride as usize));
        }
    }
    crate::drivers::virtio_gpu::scene_work_since(clock);
    staged
}

/// If this frame cannot keep the cell texture, restore the current logical
/// viewport once before building software damage. It remains owned by the PTY.
fn restore_cpu_cells<'a>(windows: impl Iterator<Item = &'a Window>) -> bool {
    let Some(id) = crate::ui::terminal::stale_cells_target() else {
        return false;
    };
    if crate::ui::terminal::surface_held() {
        return false;
    }
    let Some(w) = windows.into_iter().find(|w| w.id == id) else {
        return false;
    };
    let Some(dest) = window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) else {
        return false;
    };
    crate::ui::terminal::restore_cells_surface(id, dest, w.surf_w as usize)
}

fn window_texel_over(src: u32, dst: u32, mode: u32, opacity: u8) -> u32 {
    let sa = if mode == GspAlphaMode::None as u32 {
        255
    } else {
        src >> 24
    };
    let opacity = u32::from(opacity);
    let a = (sa * opacity + 127) / 255;
    let strength = if mode == GspAlphaMode::Premult as u32 {
        opacity
    } else {
        a
    };
    let ch = |shift: u32| {
        ((((src >> shift) & 255) * strength + ((dst >> shift) & 255) * (255 - a) + 127) / 255)
            .min(255)
    };
    ((a + ((dst >> 24) * (255 - a) + 127) / 255) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Rows of tiles in the window atlas, filled left to right. Copyable, so
/// that a piece can be tried without giving up room it does not take.
#[derive(Clone, Copy)]
struct AtlasShelf {
    x: usize,
    y: usize,
    row_h: usize,
    width: usize,
    /// Rows below this are the cursor's.
    limit: usize,
}

impl AtlasShelf {
    fn place(&mut self, w: usize, h: usize) -> Option<[u32; 2]> {
        if w == 0 || h == 0 || w > self.width {
            return None;
        }
        if self.x + w > self.width {
            self.x = 0;
            self.y += self.row_h;
            self.row_h = 0;
        }
        if self.y + h > self.limit {
            return None;
        }
        let tile = [self.x as u32, self.y as u32];
        self.x += w;
        self.row_h = self.row_h.max(h);
        Some(tile)
    }
}

/// The pointer's image its tile in the atlas was last written from, and
/// where that tile lies.
static CURSOR_TILE: Mutex<
    Option<(alloc::sync::Arc<crate::drivers::framebuffer::cursor_art::CursorImage>, [u32; 2])>,
> = Mutex::new(None);

/// The carry pieces the last staged scene shows as quads, a bit per slot.
/// The frame draws the rest into the framebuffer.
static CARRY_IN_SCENE: AtomicU16 = AtomicU16::new(0);
/// The last image generation and source origin for each tile.
static CARRY_TILE_GENERATION: Mutex<[(u32, i32, i32); crate::drivers::virtio_gpu::CARRY_QUAD_IDS.len()]> =
    Mutex::new([(0, 0, 0); crate::drivers::virtio_gpu::CARRY_QUAD_IDS.len()]);

/// Puts the carry pieces into the scene, over the windows, each as one
/// quad when it fits, or up to three cropped bands for a tall overlay.
/// A nine-slice image (a zone's) keeps only its own small image in
/// the atlas, and the shader shows it stretched (`WindowQuad::slice`), so a
/// piece of any size fits. A piece that does not fit, in the atlas or in
/// the quads with the cursor still to come, is left to the framebuffer for
/// this frame. A tile is written only for a new image or a new place in
/// the atlas: a move only moves the quad. Returns the pieces placed, a bit
/// per slot.
#[allow(clippy::too_many_arguments)]
fn stage_carry_pieces(
    atlas: &mut [u32],
    stride: usize,
    shelf: &mut AtlasShelf,
    quads: &mut [crate::drivers::virtio_gpu::WindowQuad],
    n: &mut usize,
    previous: &[crate::drivers::virtio_gpu::WindowQuad],
    cursor_room: usize,
    mark: &mut dyn FnMut(ClipRect),
) -> u16 {
    use crate::drivers::virtio_gpu::{CARRY_QUAD_IDS, WindowQuad};
    let pieces = CARRY.lock();
    let mut written = CARRY_TILE_GENERATION.lock();
    let mut staged = 0u16;
    let mut next_id = 0usize;
    for (slot, piece) in pieces.iter().enumerate() {
        let Some(piece) = piece else {
            continue;
        };
        let image = &piece.image;
        let sliced = image.border > 0;
        // The texels the tile holds: a nine-slice's own pixels, or the
        // image as it is shown.
        let (tw, th) = if sliced {
            (image.pw, image.ph)
        } else {
            (image.w, image.h)
        };
        // One quad, with room kept for the cursor's.
        if tw <= 0 || th <= 0 || *n + 2 > quads.len() || next_id >= CARRY_QUAD_IDS.len() {
            continue;
        }
        let mut trial = *shelf;
        let mut tiles = heapless::Vec::<([i32; 4], [u32; 2]), 3>::new();
        if let Some(at) = trial.place(tw as usize, th as usize) {
            let _ = tiles.push(([0, 0, tw, th], at));
        } else {
            // A full-height dock or a dragged sign may still fit beside
            // itself. Reserve every band and the cursor before writing.
            let rows = shelf.limit.saturating_sub(shelf.y + shelf.row_h);
            let Some(bands) = image.bands(rows) else { continue };
            if bands.is_empty() || *n + bands.len() + 1 > quads.len()
                || next_id + bands.len() > CARRY_QUAD_IDS.len()
            {
                continue;
            }
            trial = *shelf;
            for &band in &bands {
                let Some(at) = trial.place(band[2] as usize, band[3] as usize) else { break };
                let _ = tiles.push((band, at));
            }
            if tiles.len() != bands.len() {
                continue;
            }
        }
        if cursor_room > 0 && {
            let mut room = trial;
            room.place(cursor_room, cursor_room).is_none()
        } {
            continue;
        }
        *shelf = trial;
        for ([x, y, tw, th], tile) in tiles {
            let source = (piece.generation, x, y);
            let id = CARRY_QUAD_IDS[next_id];
            let rect = if sliced {
                [piece.x, piece.y, image.w, image.h]
            } else {
                [piece.x + x, piece.y + y, tw, th]
            };
            let slice = if sliced {
                [image.border as u32, tw as u32, th as u32]
            } else {
                [0; 3]
            };
            let kept = written[next_id] == source
                && previous.iter().any(|q| {
                    q.id == id && q.atlas == tile && q.rect[2..] == rect[2..] && q.slice == slice
                });
            if !kept {
                for row in 0..th {
                    let at = (tile[1] as usize + row as usize) * stride + tile[0] as usize;
                    if let Some(line) = atlas.get_mut(at..at + tw as usize) {
                        // An image whose pixels are the screen's goes over whole.
                        let from = (row + y) as usize * image.pw.max(0) as usize + x as usize;
                        if (sliced || (image.pw, image.ph) == (image.w, image.h))
                            && let Some(own) = image.px.get(from..from + tw as usize)
                        {
                            line.copy_from_slice(own);
                            continue;
                        }
                        for (col, px) in line.iter_mut().enumerate() {
                            *px = if sliced {
                                image.px.get(row as usize * tw as usize + col).copied().unwrap_or(0)
                            } else {
                                image.pixel(x + col as i32, y + row)
                            };
                        }
                    }
                }
                written[next_id] = source;
                mark(ClipRect {
                    x: tile[0] as i32,
                    y: tile[1] as i32,
                    w: tw,
                    h: th,
                });
            }
            quads[*n] = WindowQuad {
                wayland_commit: None, hold_witness: false,
                client_layer: None,
                shared: None,
                id,
                rect,
                atlas: tile,
                radius: 0,
                cell_row_origin: 0,
                server_frame: false,
                focused: false,
                slice,
                pose: None,
            };
            *n += 1;
            next_id += 1;
        }
        staged |= 1 << slot;
    }
    staged
}
