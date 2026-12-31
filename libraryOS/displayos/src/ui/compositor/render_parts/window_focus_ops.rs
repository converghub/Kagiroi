pub fn update_direct_scanout_now() -> bool {
    let input_critical = crate::ui::dawn::dawn_runtime_input_critical_background_active();
    let demo_active =
        (!input_critical && EXT_DEMO.lock().is_some()) || surfv2::os_demo_needs_initial_draw();
    let dev_hud = dev_hud_enabled() || phase_hud_enabled();
    let scene3d_active = pipeline::active_config().scene3d.is_active();
    update_direct_scanout(demo_active, dev_hud, scene3d_active)
}

/// 次の `draw_all` を必ず実行させ、early-return を回避するためのフラグを立てる。
pub fn force_present_once() {
    FORCE_PRESENT_ONCE.store(true, AtomicOrdering::Release);
    mark_dirty();
}

/// Apply only occlusion (text clip) without drawing windows
pub fn apply_occlusion_only() {
    let wins = WINS.lock();
    let mut rects: [ClipRect; 16] = [ClipRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }; 16];
    let mut n = 0usize;
    for w in wins.list.iter() {
        if !w.visible {
            continue;
        }
        let mut r = ClipRect {
            x: w.rect.x,
            y: w.rect.y,
            w: w.rect.w,
            h: w.rect.h,
        };
        if r.w <= 0 || r.h <= 0 {
            continue;
        }
        if n < rects.len() {
            rects[n] = r;
            n += 1;
        }
    }
    framebuffer::set_text_occlusion(&rects[..n]);
    if UI_DEBUG {
        crate::serial_println!("[UIDBG] apply_occlusion_only n={}", n);
    }
}

pub fn set_window_pos(id: u16, x: i32, y: i32) -> bool {
    let mut wins = WINS.lock();
    for w in wins.list.iter_mut() {
        if w.id == id && !w.retired {
            let before = w.footprint();
            let client = w.ext.is_some() && w.visible && w.held.is_none()
                && !window_is_initial_dawn_workspace(w);
            w.rect.x = x;
            w.rect.y = y;
            w.held = None;
            let d = union(before, w.footprint());
            if client {
                DAMAGE.lock().add_client_move(d);
            } else {
                DAMAGE.lock().add_arranged(d);
            }
            *DIRTY.lock() = true;
            return true;
        }
    }
    false
}

/// Set full window rect (x,y,w,h). Also realloc surface to match new client size.
pub fn set_window_rect(id: u16, rect: window::Rect) -> bool {
    // First attempt within current pool
    {
        let mut wins = WINS.lock();
        for w in wins.list.iter_mut() {
            if w.id == id && !w.retired {
                let before = w.footprint();
                let mut newr = rect;
                // 予約下段（テキストコンソール）を侵食しないように高さをクリップ
                if let Some((_, hfb)) = framebuffer::fb_size() {
                    let reserved_y = if framebuffer::text_console_enabled() {
                        hfb as i32 - framebuffer::text_cell_px_h()
                    } else {
                        hfb as i32
                    };
                    if newr.y >= reserved_y {
                        return false;
                    }
                    let max_h = (reserved_y - newr.y).max(1);
                    if newr.h > max_h {
                        newr.h = max_h;
                    }
                }
                let mut candidate = *w;
                candidate.rect = newr;
                let client = candidate.client_rect_for(newr);
                let (cw, ch) = (client.w, client.h);
                // A client's window shows the client's own buffer.
                let bare = w.decoration == window::Decoration::Client
                    && !cfg!(feature = "mac-graphics-workload");
                if bare || window::surface_realloc(&mut candidate, cw, ch) {
                    *w = candidate;
                    w.held = None;
                    let d = union(before, w.footprint());
                    DAMAGE.lock().add(d);
                    *DIRTY.lock() = true;
                    return true;
                }
                // Allocation failed: fall through to compaction path
                break;
            }
        }
    }
    // Try compacting then re-attempt
    if !compact_surfaces() {
        return false;
    }
    let mut wins = WINS.lock();
    for w in wins.list.iter_mut() {
        if w.id == id && !w.retired {
            let before = w.footprint();
            let mut newr = rect;
            if let Some((_, hfb)) = framebuffer::fb_size() {
                let reserved_y = if framebuffer::text_console_enabled() {
                    hfb as i32 - framebuffer::text_cell_px_h()
                } else {
                    hfb as i32
                };
                if newr.y >= reserved_y {
                    return false;
                }
                let max_h = (reserved_y - newr.y).max(1);
                if newr.h > max_h {
                    newr.h = max_h;
                }
            }
            let mut candidate = *w;
            candidate.rect = newr;
            let client = candidate.client_rect_for(newr);
            let (cw, ch) = (client.w, client.h);
            if !window::surface_realloc(&mut candidate, cw, ch) {
                return false;
            }
            *w = candidate;
            let d = union(before, w.footprint());
            DAMAGE.lock().add(d);
            *DIRTY.lock() = true;
            return true;
        }
    }
    false
}

pub fn get_window_rect(id: u16) -> Option<window::Rect> {
    let wins = WINS.lock();
    for w in wins.list.iter() {
        if w.id == id && !w.retired {
            return Some(w.rect);
        }
    }
    None
}

pub(crate) fn window_has_server_chrome(id: u16) -> bool {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == id && !w.retired)
        .is_some_and(|w| w.has_server_chrome())
}

/// Whether DisplayOS draws window `id` a title band, with its buttons.
pub(crate) fn window_has_title(id: u16) -> bool {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == id && !w.retired)
        .is_some_and(|w| w.title_h() > 0)
}

pub(crate) fn client_resize_pages(id: u16, target: window::Rect) -> Option<u64> {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == id && !w.retired && w.owner.is_some())
        .map(|w| w.frame.resize_pages(target))
}

pub(crate) fn ensure_wayland_window(
    owner: window::ownership::WindowLease,
    rect: window::Rect,
    title: &'static str,
) -> bool {
    /// The client last told that there is no place for its window: it asks
    /// again with every frame, and is answered once.
    static REFUSED: Mutex<Option<window::ownership::WindowLease>> = Mutex::new(None);
    let placed = ensure_window_with_owner(owner.id(), rect, title, Some(owner));
    if placed {
        let mut refused = REFUSED.lock();
        if *refused == Some(owner) {
            *refused = None;
        }
    } else if REFUSED.lock().replace(owner) != Some(owner) {
        crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "これ以上窓を開けません。1 つ閉じてから、もう一度起動してください",
        );
    }
    placed
}

fn ensure_window_with_owner(
    id: u16,
    rect: window::Rect,
    title: &'static str,
    owner: Option<window::ownership::WindowLease>,
) -> bool {
    let decoration = if owner.is_some() {
        window::Decoration::Client
    } else if id == FILES_WINDOW {
        window::Decoration::Own
    } else {
        window::Decoration::Server
    };
    let mut need_resize = false;
    {
        let mut wins = WINS.lock();
        for w in wins.list.iter_mut() {
            if w.id != id {
                continue;
            }
            if w.retired {
                w.owner = owner;
                w.decoration = decoration;
                need_resize = true;
                w.retired = false;
                w.tile_configure = None;
                w.visible = true;
                w.minimized = false;
                w.state = window::WinState::Normal;
                w.prev_normal_rect = None;
                w.ext = None;
                w.title = title;
                w.reseed_backing();
                *DIRTY.lock() = true;
            } else if w.owner != owner {
                return false;
            }
            if w.title != title {
                w.title = title;
                *DIRTY.lock() = true;
            }
            if w.rect.x != rect.x || w.rect.y != rect.y || w.rect.w != rect.w || w.rect.h != rect.h
            {
                need_resize = true;
            }
            if !need_resize {
                return true;
            }
            break;
        }
    }
    if need_resize {
        return set_window_rect(id, rect);
    }
    let mut wins = WINS.lock();
    if let Some(w) = wins.list.iter().find(|w| w.id == id) {
        return w.owner == owner;
    }
    // A place a client's window left is free for another window. The window
    // manager's own leave none (`close_server_window`).
    if wins.list.is_full() && !drop_retired_window(&mut wins.list) {
        return false;
    }
    let mut w = Window::new_with_decoration(id, rect, title, decoration);
    w.owner = owner;
    // The pool is taken from its end: what closed windows held comes back
    // when the others are moved together, and retired clients' windows give
    // theirs up when that is not enough.
    while owner.is_none() && w.lacks_backing() {
        if compact_surfaces_in(&mut wins.list) && w.take_backing() {
            break;
        }
        if !drop_retired_window(&mut wins.list) {
            break;
        }
    }
    // What the window manager draws itself it cannot draw without pixels: a
    // blank window that takes the keyboard would be worse than none. A
    // client brings its own.
    if owner.is_none() && w.lacks_backing() {
        return false;
    }
    if wins.push(w) {
        *DIRTY.lock() = true;
        return true;
    }
    false
}

/// Takes the place of one retired window out of the list, with the pixels
/// it kept for another client. False when there is none.
fn drop_retired_window<const N: usize>(list: &mut heapless::Vec<Window, N>) -> bool {
    let Some(at) = list.iter().position(|w| w.retired) else {
        return false;
    };
    let _ = list.remove(at);
    true
}

/// Takes a window of the window manager's own out of the list: its place
/// and its pixels are free for the next window at once. A window that came
/// back under the same id would have nothing of this one.
fn close_server_window(id: u16) -> bool {
    forget_spatial_window(id);
    ASIDE.lock().retain(|(aside, _)| *aside != id);
    let closed = {
        let mut wins = WINS.lock();
        let at = wins
            .list
            .iter()
            .position(|w| w.id == id && w.owner.is_none() && !w.retired);
        at.map(|at| wins.list.remove(at))
    };
    let Some(closed) = closed else {
        return false;
    };
    if DIRECT_SCANOUT_WIN.load(AtomicOrdering::Acquire) == id {
        force_direct_scanout_off("window_close");
    }
    if closed.visible {
        DAMAGE.lock().add(footprint_damage(closed.rect));
    }
    if *FOCUSED.lock() == Some(id) {
        focus_frontmost_visible();
    }
    mark_dirty();
    true
}

pub fn set_window_visible(id: u16, visible: bool) -> bool {
    forget_spatial_window(id);
    // Shown or hidden by anything else, a window that stepped aside for
    // another view stays as it is set here when the view is left.
    ASIDE.lock().retain(|(aside, _)| *aside != id);
    show_window(id, visible)
}

fn show_window(id: u16, visible: bool) -> bool {
    {
        let mut wins = WINS.lock();
        let Some(w) = wins.list.iter_mut().find(|w| w.id == id && !w.retired) else {
            return false;
        };
        if w.visible != visible {
            let shown = w.footprint();
            w.visible = visible;
            DAMAGE.lock().add(as_damage(shown));
            *DIRTY.lock() = true;
        }
        // Shown by anything at all, it is not behind its tab any more.
        w.minimized &= !visible;
    }
    let was_focused = *FOCUSED.lock() == Some(id);
    if !visible && was_focused {
        focus_frontmost_visible();
    }
    true
}

/// The empty windows `win open` hands out: the window manager's own, with
/// nothing behind them, for trying what can be done with a window when no
/// app is at hand.
const SCRATCH_WINDOWS: [(u16, &str); 3] = [(40, "Scratch 1"), (41, "Scratch 2"), (42, "Scratch 3")];

/// Opens an empty window in front of the others and returns its id. `None`
/// when all three are open or there is no room for another window. The
/// keyboard stays where it is.
pub fn open_scratch_window() -> Option<u16> {
    // One that stepped aside for another view is open, only hidden.
    let aside = stepped_aside();
    let wins = WINS.lock();
    let (slot, (id, title)) = SCRATCH_WINDOWS
        .into_iter()
        .enumerate()
        .find(|(_, (id, _))| {
            wins.list
                .iter()
                .find(|w| w.id == *id)
                .is_none_or(|w| !w.presence(aside.contains(&w.id)).is_open())
        })?;
    drop(wins);
    // Inside the shell's work area when the shell is shown.
    let area = shell_tile_rect().unwrap_or(window::Rect {
        x: 64,
        y: 64,
        w: 640,
        h: 400,
    });
    let step = 36 * slot as i32;
    let rect = window::Rect {
        x: area.x + 48 + step,
        y: area.y + 40 + step,
        w: (area.w - 96 - step).clamp(160, 440),
        h: (area.h - 80 - step).clamp(120, 280),
    };
    if !ensure_window_with_owner(id, rect, title, None) {
        return None;
    }
    set_window_visible(id, true);
    bring_to_front(id);
    crate::ui::shell_feed::request_refresh();
    Some(id)
}

/// The windows the terminals after the first draw in
/// (`ui::terminal::session`).
const TERMINAL_WINDOWS: [(u16, &str); 3] = {
    let [_, second, third, fourth] = crate::ui::shell::SHELL_TERMINAL_TITLES;
    [(44, second), (45, third), (46, fourth)]
};

/// The number of the terminal drawn in window `id`, as its title says it:
/// 2 to 4.
pub fn terminal_number(id: u16) -> Option<u16> {
    let at = TERMINAL_WINDOWS.iter().position(|(window, _)| *window == id)?;
    Some(at as u16 + 2)
}

/// The window of terminal `number`, whether it is open or not.
pub fn terminal_window(number: u16) -> Option<u16> {
    let at = number.checked_sub(2)?;
    TERMINAL_WINDOWS.get(at as usize).map(|(id, _)| *id)
}

/// How large a terminal's window opens on a desk, the Memo's and that of the
/// files, in units.
const TERMINAL_SIZE: (i32, i32) = (760, 480);
const MEMO_SIZE: (i32, i32) = (660, 500);
const FILES_SIZE: (i32, i32) = (1240, 760);

/// Where a window of the desktop's own opens on a desk: `size` units large,
/// or as large as `area` lets it, beside those that stand there. `None` on
/// the bench, where it fills the work area.
fn desk_window_rect(id: u16, area: window::Rect, size: (i32, i32)) -> Option<window::Rect> {
    if !crate::ui::shell::shell_ui().desk {
        return None;
    }
    let scale = crate::ui::shell::shell_scale();
    let own = |units: i32, room: i32| scale.px(units).min(room - scale.px(24)).max(200);
    let (w, h) = (own(size.0, area.w), own(size.1, area.h));
    let (x, y) = opening_place((w, h), id);
    Some(window::Rect { x, y, w, h })
}

/// Opens a window for another terminal in front of the others and gives it
/// the keyboard: the shell starts a terminal in it. Terminal `number`'s, or
/// the first that is free. Returns its id; `None` when there is none or no
/// room for another window.
pub fn open_terminal_window(number: Option<u16>) -> Option<u16> {
    let (id, title) = TERMINAL_WINDOWS.into_iter().find(|(id, _)| {
        // One that was closed a moment ago is free once its terminal has
        // ended too, with the shell's next step.
        number.is_none_or(|number| terminal_number(*id) == Some(number))
            && !window_open(*id)
            && terminal::session_of_window(*id).is_none()
    })?;
    // Over the shell's work area, as the terminal there is.
    let area = shell_tile_rect().unwrap_or(window::Rect {
        x: 64,
        y: 64,
        w: 720,
        h: 440,
    });
    let rect = desk_window_rect(id, area, TERMINAL_SIZE).unwrap_or_else(|| {
        // Each a step further in, so that the title bars of those behind it
        // can be seen and pressed.
        let step = 24 * i32::from(terminal_number(id).unwrap_or(2) - 2);
        window::Rect {
            x: area.x + 24 + step,
            y: area.y + 24 + step,
            w: (area.w - 48 - step).max(320),
            h: (area.h - 48 - step).max(200),
        }
    });
    if !ensure_window_with_owner(id, rect, title, None) {
        return None;
    }
    set_window_visible(id, true);
    bring_to_front(id);
    set_focus(Some(id));
    crate::ui::shell_feed::request_refresh();
    Some(id)
}

/// The window documents are written in (`ui::memo`).
pub const MEMO_WINDOW: u16 = 47;
/// The window of the files (`ui::files`), which draws its own header.
pub const FILES_WINDOW: u16 = 48;

/// Opens the window of the notes, or brings it to the front.
pub fn open_memo_window() -> bool {
    open_own_window(MEMO_WINDOW, "ノート", MEMO_SIZE)
}

/// Opens the window of the files, or brings it to the front.
pub fn open_files_window() -> bool {
    open_own_window(FILES_WINDOW, "ファイル", FILES_SIZE)
}

/// Opens window `id` of the desktop's own in front of the others and gives
/// it the keyboard, or brings it there when it is open. False when there is
/// no room for another window, or for its pixels: a window without any would
/// take what is typed and show nothing.
fn open_own_window(id: u16, title: &'static str, size: (i32, i32)) -> bool {
    if !window_open(id) {
        let area = shell_tile_rect().unwrap_or(window::Rect {
            x: 64,
            y: 64,
            w: 720,
            h: 440,
        });
        let rect = desk_window_rect(id, area, size).unwrap_or(window::Rect {
            x: area.x + 32,
            y: area.y + 20,
            w: (area.w - 64).max(360),
            h: (area.h - 40).max(240),
        });
        if !ensure_window_with_owner(id, rect, title, None) {
            return false;
        }
    }
    set_window_visible(id, true);
    crate::ui::shell_palette::follow_tiles();
    bring_to_front(id);
    set_focus(Some(id));
    crate::ui::shell_feed::request_refresh();
    true
}

/// Whether window `id` is open: listed, and in view or out of it for a
/// reason that keeps it (`Presence::is_open`).
pub fn window_open(id: u16) -> bool {
    let aside = stepped_aside();
    let wins = WINS.lock();
    wins.list
        .iter()
        .any(|w| w.id == id && w.presence(aside.contains(&id)).is_open())
}

/// Whether window `id` is behind its tab.
pub fn window_minimized(id: u16) -> bool {
    WINS.lock()
        .list
        .iter()
        .any(|w| w.id == id && !w.retired && w.minimized)
}

/// True for a window whose place the keyboard can change: every one but the
/// desktop and the terminal it hosts.
pub fn can_arrange(id: u16) -> bool {
    !tile_host(id) && window_open(id)
}

/// Puts window `id` behind its tab: out of view, and open with everything
/// in it. False for the desktop and for the terminal it hosts, which have
/// no tab to come back from, and for a window that is not there.
pub fn minimize_window(id: u16) -> bool {
    if tile_host(id) || !set_window_minimized(id) {
        return false;
    }
    let _ = set_window_visible(id, false);
    // A tile behind its tab gives the work area, or its pane, back.
    crate::ui::shell_palette::follow_tiles();
    crate::ui::shell_feed::request_refresh();
    true
}

/// Puts every window behind its tab: what lies under them is seen whole.
pub fn minimize_all() {
    let shown: heapless::Vec<u16, 16> = WINS
        .lock()
        .list
        .iter()
        .filter(|w| w.visible && !w.retired && !w.is_popup())
        .map(|w| w.id)
        .take(16)
        .collect();
    for id in shown {
        let _ = minimize_window(id);
    }
}

/// The windows the home was cleared of, the one in front last, with the
/// client each belonged to then.
static CLEARED: crate::util::sync::Mutex<alloc::vec::Vec<(u16, Option<window::ownership::WindowLease>)>> =
    crate::util::sync::Mutex::new(alloc::vec::Vec::new());

/// Clears the home: puts every window away. When none is out, those that
/// went that way come back as they lay, and the front one gets the keyboard.
pub fn clear_or_restore() {
    let (out, away) = {
        let wins = WINS.lock();
        let of = |minimized: bool| -> alloc::vec::Vec<(u16, Option<window::ownership::WindowLease>)> {
            wins.list
                .iter()
                .filter(|w| !w.retired && !w.is_popup() && !tile_host(w.id))
                .filter(|w| if minimized { w.minimized } else { w.visible })
                .map(|w| (w.id, w.owner))
                .collect()
        };
        (of(false), of(true))
    };
    let mut cleared = CLEARED.lock();
    // What was brought back or closed since is none of them any more.
    cleared.retain(|one| away.contains(one));
    if !out.is_empty() {
        cleared.retain(|one| !out.contains(one));
        cleared.extend(out);
        drop(cleared);
        minimize_all();
        return;
    }
    let back = core::mem::take(&mut *cleared);
    drop(cleared);
    for (id, _) in &back {
        let _ = set_window_visible(*id, true);
    }
    if let Some((front, _)) = back.last() {
        reflow_tiles();
        bring_to_front(*front);
        set_focus(Some(*front));
    }
    crate::ui::shell_feed::request_refresh();
}

fn set_window_minimized(id: u16) -> bool {
    let mut wins = WINS.lock();
    match wins.list.iter_mut().find(|w| w.id == id && !w.retired) {
        Some(w) => {
            w.minimized = true;
            true
        }
        None => false,
    }
}

pub(crate) fn wayland_window_id_available(id: u16) -> bool {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == id)
        .is_none_or(|w| w.retired)
}

pub(crate) fn wayland_window_backing_rect(
    owner: window::ownership::WindowLease,
) -> Option<window::Rect> {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == owner.id() && (w.retired || w.owner == Some(owner)))
        .map(|w| w.rect)
}

pub(crate) fn pending_tile_configures() -> heapless::Vec<
    (
        window::ownership::WindowLease,
        window::configure::ConfigureSize,
    ),
    8,
> {
    WINS.lock()
        .list
        .iter()
        .filter(|w| !w.retired)
        .filter_map(|w| Some((w.owner?, w.tile_configure?)))
        .collect()
}

pub(crate) fn tile_configure_sent(
    owner: window::ownership::WindowLease,
    size: window::configure::ConfigureSize,
) {
    if let Some(w) = WINS
        .lock()
        .list
        .iter_mut()
        .find(|w| !w.retired && w.owner == Some(owner) && w.tile_configure == Some(size))
    {
        w.tile_configure = None;
    }
}

/// Keeps what a client's window shows after the client is gone (a docked
/// panel, `ui::window::panel_dock`): copies the picture into DisplayOS memory,
/// dimmed so that it reads as not live, and shows the copy instead. The
/// window keeps its owner lease, stays where it is and is retired later
/// (`retire_wayland_window`); the returned frame must outlive that. `None`
/// when the window shows no client picture.
pub(crate) fn freeze_wayland_window(
    owner: window::ownership::WindowLease,
) -> Option<alloc::boxed::Box<[u32]>> {
    let rect = {
        let mut wins = WINS.lock();
        let w = wins
            .list
            .iter_mut()
            .find(|w| w.owner == Some(owner) && !w.retired && w.visible)?;
        let ext = w.ext?;
        if ext.is_null() || ext.stride < ext.w {
            return None;
        }
        let (cw, ch, stride) = (ext.w as usize, ext.h as usize, ext.stride as usize);
        let mut copy = alloc::vec::Vec::new();
        copy.try_reserve_exact(cw * ch).ok()?;
        for y in 0..ch {
            // Safety: the client's pool is still mapped (the caller holds the
            // window before it unmaps the pools) and `ext` describes it.
            let row = unsafe { core::slice::from_raw_parts(ext.pixels.add(y * stride), cw) };
            copy.extend(row.iter().map(|&px| dim_held_pixel(px)));
        }
        let frame = copy.into_boxed_slice();
        w.ext = Some(crate::ui::surface::ExternalSurfaceRef {
            pixels: frame.as_ptr(),
            stride: ext.w,
            w: ext.w,
            h: ext.h,
            opaque: true,
        });
        w.wayland_commit = None;
        *DIRTY.lock() = true;
        (w.client_rect(), frame)
    };
    let (shown, frame) = rect;
    damage_rect(shown.x, shown.y, shown.w, shown.h);
    Some(frame)
}

/// A kept picture is drawn at three fifths of its brightness over a gray:
/// visibly not the live client, still readable.
fn dim_held_pixel(px: u32) -> u32 {
    let mix = |c: u32| (c * 3 + 0x30 * 2) / 5;
    let (r, g, b) = ((px >> 16) & 0xFF, (px >> 8) & 0xFF, px & 0xFF);
    0xFF00_0000 | (mix(r) << 16) | (mix(g) << 8) | mix(b)
}

/// Retire only this client incarnation. Keep its DisplayOS-owned backing in
/// the bounded window pool for reuse; no client buffer or focus is retained.
/// This avoids consuming the bump-allocated surface pool on every reopen.
pub(crate) fn retire_wayland_window(owner: window::ownership::WindowLease) -> bool {
    let id = owner.id();
    let rect = {
        let mut wins = WINS.lock();
        let Some(w) = wins.list.iter_mut().find(|w| w.id == id) else {
            return true;
        };
        if w.owner != Some(owner) || w.retired {
            return false;
        }
        let shown = w.footprint();
        w.ext = None;
        w.visible = false;
        w.minimized = false;
        w.retired = true;
        w.tile_configure = None;
        w.owner = None;
        w.title = "";
        shown
    };
    if DIRECT_SCANOUT_WIN.load(AtomicOrdering::Acquire) == id {
        force_direct_scanout_off("wayland_retire");
    }
    DAMAGE.lock().add(as_damage(rect));
    let was_focused = *FOCUSED.lock() == Some(id);
    if was_focused {
        focus_frontmost_visible();
    }
    mark_dirty();
    true
}

pub fn is_maximized(id: u16) -> bool {
    let wins = WINS.lock();
    for w in wins.list.iter() {
        if w.id == id && !w.retired {
            return matches!(w.state, window::WinState::Maximized);
        }
    }
    false
}

/// 最前面からヒットテストして、座標(x,y)にある可視ウィンドウのIDを返す
pub(crate) fn wayland_pointer_target(
    x: i32,
    y: i32,
) -> Option<(window::ownership::WindowLease, i32, i32)> {
    // The dock and the cards of the bar lie over the windows, and the first
    // guide has every press.
    if crate::ui::shell_welcome::is_open()
        || crate::ui::shell_dock::covers(x, y)
        || crate::ui::shell_bar::covers(x, y)
    {
        return None;
    }
    let palette = crate::ui::shell_palette::hides_windows();
    let wins = WINS.lock();
    let w = wins
        .list
        .iter()
        .rev()
        .find(|w| w.visible_in_workspace(palette) && w.takes_pointer(x, y))?;
    let r = w.client_rect();
    if w.retired || !window::hit_rect(r, x, y) {
        return None;
    }
    Some((w.owner?, x - r.x, y - r.y))
}

/// The topmost window whose rectangle, grown by `margin` on every side,
/// holds (x, y): the one whose frame's edge band lies there.
pub fn topmost_near(x: i32, y: i32, margin: i32) -> Option<u16> {
    let palette_open = crate::ui::shell_palette::hides_windows();
    let wins = WINS.lock();
    wins.list
        .iter()
        .rev()
        .filter(|w| w.visible_in_workspace(palette_open))
        .find(|w| {
            if !w.has_server_chrome() {
                return w.takes_pointer(x, y);
            }
            let r = w.rect;
            x >= r.x - margin && x < r.x + r.w + margin && y >= r.y - margin && y < r.y + r.h + margin
        })
        .map(|w| w.id)
}

/// The desktop's own window: the shell draws on it, below every floating
/// window (`window_is_initial_dawn_workspace`).
pub(crate) const DESKTOP_WINDOW: u16 = SHELL_WINDOW_ID;

pub fn topmost_at(x: i32, y: i32) -> Option<u16> {
    let palette_open = crate::ui::shell_palette::hides_windows();
    let wins = WINS.lock();
    for w in wins.list.iter().rev() {
        if !w.visible_in_workspace(palette_open) {
            continue;
        }
        if w.takes_pointer(x, y) {
            return Some(w.id);
        }
    }
    None
}

pub fn bring_to_front(id: u16) {
    let mut wins = WINS.lock();
    // A popup lies above its window already, and takes no focus of its own.
    if wins.list.iter().any(|w| w.id == id && w.is_popup()) {
        return;
    }
    // The Dawn workspace is the desktop itself: focusing it must never lift
    // it above application windows, so it keeps its place at the bottom.
    let is_desktop = wins
        .list
        .iter()
        .any(|w| w.id == id && window_is_initial_dawn_workspace(w));
    if is_desktop {
        drop(wins);
        apply_focus(Some(id));
        return;
    }
    if let Some(pos) = wins.list.iter().position(|w| w.id == id && !w.retired) {
        // heapless::Vec::remove returns Option<T> in newer versions; our Vec::remove returns T
        let w = wins.list.remove(pos);
        let shown = w.footprint();
        let _ = wins.list.push(w);
        raise_dialogs(&mut wins.list, id);
        raise_popups(&mut wins.list);
        // Its place in the stack changed, not what it shows; its shadow now
        // lies over the windows it came in front of.
        DAMAGE.lock().add_arranged(as_damage(shown));
        *DIRTY.lock() = true;
    }
    drop(wins);
    apply_focus(Some(id));
}

/// The layout the shell shows and where its surface lies on the screen.
/// `None` when the shell is not what the screen shows.
pub(crate) fn shell_layout_on_screen() -> Option<(crate::ui::shell::ShellLayoutV1, i32, i32)> {
    let layout = window::shell_shown_layout()?;
    if layout.work_area().is_empty() {
        return None;
    }
    let wins = WINS.lock();
    let client = wins
        .list
        .iter()
        .find(|w| w.id == SHELL_WINDOW_ID && w.visible && !w.retired)?
        .client_rect();
    Some((layout, client.x, client.y))
}

/// The shell's whole work area, in screen coordinates.
fn shell_tile_rect() -> Option<window::Rect> {
    let (layout, x, y) = shell_layout_on_screen()?;
    let area = layout.work_area();
    Some(window::Rect {
        x: x + area.x,
        y: y + area.y,
        w: area.w,
        h: area.h,
    })
}

/// Where a maximized window stands while the shell is shown: the pane that
/// shows it, or the whole work area while that is one. `Some(None)` when
/// the work area is split and no pane shows the window.
fn shell_tile_place(id: u16) -> Option<Option<window::Rect>> {
    let (layout, x, y) = shell_layout_on_screen()?;
    Some(layout.tile_rect_of(id).map(|r| window::Rect {
        x: x + r.x,
        y: y + r.y,
        w: r.w,
        h: r.h,
    }))
}

/// True for a window that is a tile, in view or stepped back. A tile behind
/// its tab has no place in the work area until it is shown again.
pub fn is_tile(id: u16) -> bool {
    !tile_host(id)
        && WINS.lock().list.iter().any(|w| {
            w.id == id && !w.retired && !w.minimized && w.state == window::WinState::Maximized
        })
}

/// The tile that has the keyboard.
pub fn focused_tile() -> Option<u16> {
    let focused = (*FOCUSED.lock())?;
    is_tile(focused).then_some(focused)
}

/// True for the surfaces a tile is made of or lies in: they are never tiles.
fn tile_host(id: u16) -> bool {
    id == SHELL_WINDOW_ID || id == terminal::TERMINAL_PRIMARY_WINDOW_ID
}

/// True while a tile is in view.
pub fn tile_shown() -> bool {
    WINS.lock().list.iter().any(|w| {
        !w.retired && w.visible && !tile_host(w.id) && w.state == window::WinState::Maximized
    })
}

/// Makes the window a tile of the work area, or lets it float again with
/// the rectangle it had. Returns false when there is no such window.
pub fn set_window_tiled(id: u16, tiled: bool) -> bool {
    let now = {
        let wins = WINS.lock();
        let Some(w) = wins.list.iter().find(|w| w.id == id && !w.retired) else {
            return false;
        };
        w.state == window::WinState::Maximized
    };
    if now != tiled && !tile_host(id) {
        toggle_maximize(id);
    }
    crate::ui::shell_palette::follow_tiles();
    is_maximized(id) == tiled
}

/// Keeps the tiles where the work area is: after the composition moved it,
/// every maximized window takes the new rectangle.
pub fn reflow_tiles() {
    crate::ui::shell_palette::follow_tiles();
    let Some((layout, ox, oy)) = shell_layout_on_screen() else {
        return;
    };
    // Split into panes, a tile is in view exactly while a pane shows it.
    let paned = layout.paned();
    let mut show: alloc::vec::Vec<u16> = alloc::vec::Vec::new();
    let mut hide: alloc::vec::Vec<u16> = alloc::vec::Vec::new();
    {
        let mut wins = WINS.lock();
        for slot in 0..wins.list.len() {
            let w = wins.list[slot];
            let follows = !w.retired
                && !w.minimized
                && !tile_host(w.id)
                && w.state == window::WinState::Maximized;
            if !follows {
                continue;
            }
            let Some(place) = layout.tile_rect_of(w.id) else {
                if w.visible {
                    hide.push(w.id);
                }
                continue;
            };
            let tile = window::Rect {
                x: ox + place.x,
                y: oy + place.y,
                w: place.w,
                h: place.h,
            };
            if w.rect != tile && window::resize_tile_backing(&mut wins.list, slot, tile) {
                wins.list[slot].rect = tile;
                DAMAGE.lock().add(union(w.footprint(), wins.list[slot].footprint()));
                *DIRTY.lock() = true;
            }
            if paned && !w.visible {
                show.push(w.id);
            }
        }
    }
    for id in hide {
        let _ = set_window_visible(id, false);
    }
    for id in show {
        let _ = set_window_visible(id, true);
    }
}

/// Puts the floating windows that cover most of the first terminal behind
/// their tabs. The terminal lies under every window, so picking it by its tab
/// or a key would otherwise give it the keyboard and leave what is typed out
/// of sight. A window that leaves most of it in view stays.
pub fn floats_uncover_terminal() {
    let Some((layout, x, y)) = shell_layout_on_screen() else {
        return;
    };
    let main = layout.main;
    let terminal = window::Rect {
        x: x + main.x,
        y: y + main.y,
        w: main.w,
        h: main.h,
    };
    // One that stepped aside for another view would come back over it.
    let aside = stepped_aside();
    let covering: heapless::Vec<u16, { crate::ui::shell::SHELL_MAX_WINDOWS }> = WINS
        .lock()
        .list
        .iter()
        .filter(|w| {
            !w.retired
                && (w.visible || aside.contains(&w.id))
                && !tile_host(w.id)
                && w.state == window::WinState::Normal
                && window::geometry::covers_most(w.rect, terminal)
        })
        .map(|w| w.id)
        .collect();
    for id in covering {
        let _ = minimize_window(id);
    }
}

/// Takes the tiles out of the way of the work area, which is about to show
/// the terminal or another view. They stay listed and come back when they
/// are picked.
pub fn tiles_step_back() {
    let hidden: alloc::vec::Vec<u16> = {
        let wins = WINS.lock();
        wins.list
            .iter()
            .filter(|w| {
                !w.retired
                    && w.visible
                    && !tile_host(w.id)
                    && w.state == window::WinState::Maximized
            })
            .map(|w| w.id)
            .collect()
    };
    for id in hidden {
        let _ = set_window_visible(id, false);
    }
    crate::ui::shell_palette::follow_tiles();
}

/// The floating windows that stepped aside for a view that fills the work
/// area, with the client each belonged to then.
static ASIDE: crate::util::sync::Mutex<alloc::vec::Vec<(u16, Option<window::ownership::WindowLease>)>> =
    crate::util::sync::Mutex::new(alloc::vec::Vec::new());

/// Takes the floating windows out of the way of a view that fills the work
/// area, which they would lie over. They come back when the view is left
/// (`floats_come_back`); one that is picked, closed or shown otherwise in
/// the meantime is no longer held.
pub fn floats_step_aside() {
    let floating: alloc::vec::Vec<(u16, Option<window::ownership::WindowLease>)> = {
        let wins = WINS.lock();
        wins.list
            .iter()
            .filter(|w| {
                !w.retired
                    && w.visible
                    && !w.is_popup()
                    && !tile_host(w.id)
                    && w.state == window::WinState::Normal
            })
            .map(|w| (w.id, w.owner))
            .collect()
    };
    for (id, owner) in floating {
        let mut aside = ASIDE.lock();
        if aside.try_reserve(1).is_err() {
            // No room to remember it: it stays where it is.
            continue;
        }
        aside.push((id, owner));
        drop(aside);
        let _ = show_window(id, false);
    }
}

/// The windows that stepped aside for a view. They are open:
/// listed, with their tabs, and their places are not free.
fn stepped_aside() -> alloc::vec::Vec<u16> {
    ASIDE.lock().iter().map(|(id, _)| *id).collect()
}

/// Shows again the floating windows that stepped aside for a view, in the
/// order the windows lie in.
pub fn floats_come_back() {
    let aside = core::mem::take(&mut *ASIDE.lock());
    for (id, owner) in aside {
        let still = WINS.lock().list.iter().any(|w| {
            w.id == id
                && !w.retired
                && !w.visible
                && w.owner == owner
                && w.state == window::WinState::Normal
        });
        if still {
            let _ = show_window(id, true);
        }
    }
}

pub fn toggle_maximize(id: u16) {
    // With the shell shown a maximized window is a tile of its work area:
    // the bars, the rail and the panels stay where they are.
    // A window no pane shows yet takes the whole area until one does.
    let tile = shell_tile_place(id)
        .and_then(|place| place.or_else(shell_tile_rect))
        .filter(|_| !tile_host(id));
    let mut wins = WINS.lock();
    for slot in 0..wins.list.len() {
        let mut w = wins.list[slot];
        if w.id == id && !w.retired {
            use crate::drivers::framebuffer;
            if let Some((wfb, hfb)) = framebuffer::fb_size() {
                let old = w.footprint();
                match w.state {
                    window::WinState::Maximized => {
                        // 元に戻す: 記憶があればそれを、無ければ従来の既定値
                        w.state = window::WinState::Normal;
                        if let Some(r) = w.prev_normal_rect.take() {
                            w.rect = r;
                        } else {
                            w.rect.w = 360;
                            w.rect.h = 220;
                            w.rect.x = 24;
                            w.rect.y = 40;
                        }
                    }
                    _ => {
                        // 最大化前の矩形を保存
                        if w.state == window::WinState::Normal {
                            w.prev_normal_rect = Some(w.rect);
                        }
                        w.state = window::WinState::Maximized;
                        if let Some(tile) = tile {
                            w.rect = tile;
                        } else {
                            w.rect.x = 0;
                            w.rect.y = 0;
                            w.rect.w = wfb as i32;
                            let reserve = if framebuffer::text_console_enabled() {
                                framebuffer::text_cell_px_h()
                            } else {
                                0
                            };
                            let target_h = (hfb as i32) - reserve;
                            w.rect.h = if target_h > 1 { target_h } else { 1 };
                        }
                    }
                }
                if !window::resize_tile_backing(&mut wins.list, slot, w.rect) {
                    return;
                }
                let updated = &mut wins.list[slot];
                (updated.rect, updated.state, updated.prev_normal_rect) =
                    (w.rect, w.state, w.prev_normal_rect);
                let d = union(old, wins.list[slot].footprint());
                DAMAGE.lock().add(d);
            }
            *DIRTY.lock() = true;
            break;
        }
    }
}

pub fn is_dirty() -> bool {
    *DIRTY.lock()
}
#[track_caller]
pub fn mark_dirty() {
    #[cfg(feature = "task-permit-runner")]
    crate::runtime::idle_window::note_site_caller(
        crate::runtime::idle_window_core::SITE_DIRTY,
        core::panic::Location::caller(),
    );
    *DIRTY.lock() = true;
}

/// Dirty を立てる（デバッグ用タグ付き）。
#[track_caller]
pub fn mark_dirty_tag(tag: &str) {
    #[cfg(feature = "task-permit-runner")]
    crate::runtime::idle_window::note_site_text(
        crate::runtime::idle_window_core::SITE_DIRTY_TAG,
        tag,
        core::panic::Location::caller().line(),
    );
    *DIRTY.lock() = true;
    static LOGGED: AtomicU32 = AtomicU32::new(0);
    let n = LOGGED.fetch_add(1, AtomicOrdering::Relaxed);
    if !crate::runtime::tasks::gpu_perf_visual_quiet_mode() && n < 16 {
        crate::serial_println!(
            "[GUI] mark_dirty tag={} draws={} presents={}",
            tag,
            draw_call_count(),
            present_count()
        );
    }
}

pub fn set_soul_enabled(on: bool) {
    *SOUL_ENABLED.lock() = on;
    mark_dirty();
}
pub fn soul_enabled() -> bool {
    *SOUL_ENABLED.lock()
}

/// The frame a window shows while its edges are dragged: the window keeps
/// its rectangle and its surface, and is drawn at this one until the size
/// is committed once on release (`set_window_rect`). No surface is
/// allocated and no client is configured per pointer move.
static RESIZE_PREVIEW: Mutex<Option<(u16, window::Rect)>> = Mutex::new(None);

/// The rectangle window `id` is drawn at while it is resized.
pub(crate) fn resize_preview_rect(id: u16) -> Option<window::Rect> {
    (*RESIZE_PREVIEW.lock()).and_then(|(shown, rect)| (shown == id).then_some(rect))
}

/// Shows window `id` at `rect` while it is resized, or as its own
/// rectangle again with `None`. Damages what it covered and what it covers.
pub fn set_resize_preview(id: u16, rect: Option<window::Rect>) {
    let committed = get_window_rect(id);
    let before = {
        let mut preview = RESIZE_PREVIEW.lock();
        let before = match *preview {
            Some((shown, r)) if shown == id => Some(r),
            _ if rect.is_none() => return,
            _ => committed,
        };
        *preview = rect.map(|r| (id, r));
        before
    };
    let after = rect.or(committed);
    if let (Some(a), Some(b)) = (before, after)
        && a != b
    {
        DAMAGE.lock().add(union(window_footprint(a), window_footprint(b)));
        *DIRTY.lock() = true;
    }
}

/// What the frames since boot cost, for a diagnostic line about once a
/// second while they are drawn: frames that composed, of those the ones
/// that composed the whole screen, pixels composed, and bytes of the window
/// atlas sent to the GPU; then the same for frames drawn while a window was
/// carried by its title bar or its edges.
static WORK: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
const WORK_FRAMES: usize = 0;
const WORK_FULL: usize = 1;
const WORK_PX: usize = 2;
const WORK_ATLAS_BYTES: usize = 3;
const WORK_DRAG_FRAMES: usize = 4;
const WORK_DRAG_PX: usize = 5;
const WORK_DRAG_ATLAS_BYTES: usize = 6;
static WORK_LOGGED: AtomicU64 = AtomicU64::new(0);

fn note_work(slot: usize, drag_slot: usize, amount: u64) {
    WORK[slot].fetch_add(amount, AtomicOrdering::Relaxed);
    if crate::ui::dispatch::is_dragging() {
        WORK[drag_slot].fetch_add(amount, AtomicOrdering::Relaxed);
    }
}

/// Counts a frame that composed `px` pixels (`full`: the whole screen).
fn note_composed(px: u64, full: bool) {
    note_work(WORK_FRAMES, WORK_DRAG_FRAMES, 1);
    note_work(WORK_PX, WORK_DRAG_PX, px);
    if full {
        WORK[WORK_FULL].fetch_add(1, AtomicOrdering::Relaxed);
    }
    let now = orchestrator::monotonic_ms();
    let last = WORK_LOGGED.load(AtomicOrdering::Relaxed);
    if now.saturating_sub(last) >= 1000
        && WORK_LOGGED
            .compare_exchange(last, now, AtomicOrdering::Relaxed, AtomicOrdering::Relaxed)
            .is_ok()
    {
        let w = |i: usize| WORK[i].load(AtomicOrdering::Relaxed);
        crate::serial_println!(
            "[GUI][PERF] frame_work frames={} full={} composed_px={} atlas_bytes={} drag_frames={} drag_composed_px={} drag_atlas_bytes={} ms={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
            w(WORK_FRAMES),
            w(WORK_FULL),
            w(WORK_PX),
            w(WORK_ATLAS_BYTES),
            w(WORK_DRAG_FRAMES),
            w(WORK_DRAG_PX),
            w(WORK_DRAG_ATLAS_BYTES),
            now
        );
    }
}

/// What the pointer carries over the shell, shown above the windows: the
/// part of a pane a carried tab would go to (`CARRY_ZONE`), and the ghost
/// of what is carried (`CARRY_GHOST`: a tab, a panel's header, or the line
/// a boundary would take). The shell draws each image once
/// (`ui::shell::render_carry_*`); a move of the pointer only moves it and
/// damages where it was and where it is now.
pub(crate) const CARRY_ZONE: usize = 3;
pub(crate) const CARRY_GHOST: usize = 4;
/// The dock of a desk (`ui::shell_dock`), over the windows and under
/// everything else that lies over them.
pub(crate) const CARRY_DOCK: usize = 0;
/// The first guide (`ui::shell_welcome`), over the windows and the dock.
pub(crate) const CARRY_WELCOME: usize = 1;
/// The open sheet of a desk: the search, the messages (`ui::shell_search`).
pub(crate) const CARRY_SEARCH: usize = 2;
/// The size proposed from the keyboard, above the client's own picture.
pub(crate) const CARRY_RESIZE: usize = 5;
/// The candidates of what is composed in a client's field (`ui::client_ime`).
pub(crate) const CARRY_CANDIDATES: usize = 6;
/// The open menu (`ui::shell_menu`), above what is carried.
pub(crate) const CARRY_MENU: usize = 7;
/// The pictures of what is open (`ui::shell_overview`).
pub(crate) const CARRY_OVERVIEW: usize = 8;
/// The cards of the notices (`ui::shell_toast`), above everything else but
/// the card of the bar, which they make room for.
pub(crate) const CARRY_TOAST: usize = 9;
/// The card of a sign of the bar (`ui::shell_bar`).
pub(crate) const CARRY_BAR: usize = 10;
const CARRY_SLOTS: usize = 11;

pub(crate) struct CarryPiece {
    x: i32,
    y: i32,
    image: crate::ui::shell::ShellCarryImageV1,
    /// New with every image, so that a copy kept elsewhere knows it is old.
    generation: u32,
}

impl CarryPiece {
    fn rect(&self) -> window::Rect {
        window::Rect {
            x: self.x,
            y: self.y,
            w: self.image.w,
            h: self.image.h,
        }
    }
}

static CARRY: Mutex<[Option<CarryPiece>; CARRY_SLOTS]> = Mutex::new([const { None }; CARRY_SLOTS]);
static CARRY_GENERATION: AtomicU32 = AtomicU32::new(0);
/// Whether the scene or the framebuffer shows each piece. Locked after
/// `CARRY`.
static CARRY_HOLDERS: Mutex<Holders<CARRY_SLOTS>> = Mutex::new(Holders::new());

/// Shows carry piece `slot` with its top left at `at` on the screen, with
/// `image` as its new image or with the one it has; `None` takes it away.
pub(crate) fn set_carry_piece(
    slot: usize,
    at: Option<(i32, i32)>,
    image: Option<crate::ui::shell::ShellCarryImageV1>,
) {
    let renewed = image.is_some();
    let (before, after) = {
        let mut pieces = CARRY.lock();
        let Some(entry) = pieces.get_mut(slot) else {
            return;
        };
        let before = entry.as_ref().map(CarryPiece::rect);
        match (at, image) {
            (None, _) => *entry = None,
            (Some((x, y)), Some(image)) => {
                let generation = CARRY_GENERATION
                    .fetch_add(1, AtomicOrdering::Relaxed)
                    .wrapping_add(1);
                *entry = Some(CarryPiece {
                    x,
                    y,
                    image,
                    generation,
                });
            }
            (Some((x, y)), None) => match entry.as_mut() {
                Some(piece) => {
                    piece.x = x;
                    piece.y = y;
                }
                None => return,
            },
        }
        let after = entry.as_ref().map(CarryPiece::rect);
        if before == after && !renewed {
            return;
        }
        (before, after)
    };
    let mut damage = DAMAGE.lock();
    for r in [before, after].into_iter().flatten() {
        // The piece lies over what is under it and changes none of it.
        damage.add_arranged(ClipRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        });
    }
    drop(damage);
    *DIRTY.lock() = true;
}

/// The frame about to be drawn shows the pieces of `staged` in its scene
/// (as `CARRY_IN_SCENE` says it) and the rest in the framebuffer: what has
/// to be drawn again for the pieces that changed sides joins its damage,
/// `rects`, unless it is drawn whole (`full`), and what it presents.
fn damage_for_carry(staged: u16, full: bool, rects: &mut [ClipRect; 16], len: &mut usize) {
    let again = {
        let pieces = CARRY.lock();
        let at = core::array::from_fn(|slot| {
            pieces[slot].as_ref().map(|piece| {
                let r = piece.rect();
                ClipRect { x: r.x, y: r.y, w: r.w, h: r.h }
            })
        });
        CARRY_HOLDERS.lock().hand_over(staged, &at)
    };
    let mut damage = DAMAGE.lock();
    for r in again.into_iter().flatten() {
        damage.add_arranged(r);
        if !full {
            fold(rects, len, r);
        }
    }
    drop(damage);
    merge_overlapping_damage(rects, len);
}

/// Draws the carry pieces the scene does not show (`staged`, as
/// `CARRY_IN_SCENE` says it) over what this frame drew: inside `damage`,
/// or everywhere with `full`, and within `bounds`. Each pixel is blended
/// once, also where damage overlaps.
fn draw_carry_pieces(damage: &[ClipRect], full: bool, staged: u16, bounds: ClipRect) {
    let pieces = CARRY.lock();
    let mut holders = CARRY_HOLDERS.lock();
    let mut row: alloc::vec::Vec<u32> = alloc::vec::Vec::new();
    for (slot, piece) in pieces.iter().enumerate() {
        let shown = piece
            .as_ref()
            .filter(|_| staged & (1 << slot) == 0)
            .and_then(|piece| {
                let r = piece.rect();
                let r = ClipRect { x: r.x, y: r.y, w: r.w, h: r.h };
                Some((piece, intersect_clip(r, bounds)?))
            });
        holders.drew(slot, shown.map(|(_, area)| area));
        let Some((piece, area)) = shown else {
            continue;
        };
        for y in area.y..area.y + area.h {
            let mut spans: heapless::Vec<(i32, i32), 17> = heapless::Vec::new();
            if full {
                let _ = spans.push((area.x, area.x + area.w));
            } else {
                for d in damage.iter().filter(|d| y >= d.y && y < d.y + d.h) {
                    let (x0, x1) = (d.x.max(area.x), (d.x + d.w).min(area.x + area.w));
                    if x0 < x1 {
                        let _ = spans.push((x0, x1));
                    }
                }
            }
            spans.sort_unstable();
            let mut at = 0;
            while at < spans.len() {
                let (x0, mut x1) = spans[at];
                at += 1;
                while at < spans.len() && spans[at].0 <= x1 {
                    x1 = x1.max(spans[at].1);
                    at += 1;
                }
                row.clear();
                row.extend((x0..x1).map(|x| piece.image.pixel(x - piece.x, y - piece.y)));
                framebuffer::blit_premultiplied_argb8888(x0, y, x1 - x0, 1, &row, row.len());
            }
        }
    }
}

pub fn force_full_next_tag(tag: &'static str) {
    *FORCE_FULL.lock() = true;
    static FORCE_FULL_LOGGED: AtomicU32 = AtomicU32::new(0);
    let n = FORCE_FULL_LOGGED.fetch_add(1, AtomicOrdering::Relaxed);
    if n < 16 {
        crate::serial_println!("[GUI] force_full tag={} count={}", tag, n + 1);
    }
}

pub fn force_full_next() {
    force_full_next_tag("legacy");
}

/// Force direct scanout off and restore framebuffer scanout.
pub fn force_direct_scanout_off(reason: &'static str) {
    let was_on = DIRECT_SCANOUT.swap(false, AtomicOrdering::AcqRel);
    DIRECT_SCANOUT_WIN.store(0, AtomicOrdering::Release);
    if was_on {
        surfv2::set_zero_copy_target(None);
        let _ = crate::drivers::virtio_gpu::set_scanout_framebuffer();
        if framebuffer::shadow_available() {
            framebuffer::shadow_set_enabled(!renderer_mode_is_gpu_full());
        }
        crate::serial_println!("[GUI][GPU] direct_scanout=off reason={}", reason);
        force_full_next_tag("direct_scanout_off");
        mark_dirty_tag("direct_scanout_off");
    }
}

/// Diagnostics: how many draw_all calls have occurred.
pub fn draw_call_count() -> u32 {
    DRAW_CALLS.load(AtomicOrdering::Relaxed)
}

/// Diagnostics: how many presents have been recorded.
pub fn present_count() -> u32 {
    PRESENT_CALLS_TOTAL.load(AtomicOrdering::Relaxed)
}

// ---------------- Focus control ----------------
fn apply_focus(next: Option<u16>) {
    if next.is_some_and(|id| {
        !WINS
            .lock()
            .list
            .iter()
            .any(|w| w.id == id && w.visible && !w.retired && !w.is_popup())
    }) {
        return;
    }
    let prev = *FOCUSED.lock();
    if prev == next {
        return;
    }
    *FOCUSED.lock() = next;
    crate::ui::window_keys::focus_changed(next);
    // The frames of the window that lost the focus and of the one that got
    // it change color, and a translucent client is blended otherwise while
    // it has the focus. Dawn's own surface shows its focus itself.
    {
        let wins = WINS.lock();
        let mut damage = DAMAGE.lock();
        for w in wins.list.iter().filter(|w| {
            (Some(w.id) == prev || Some(w.id) == next)
                && w.visible
                && !w.retired
                && !window_is_initial_dawn_workspace(w)
        }) {
            damage.add(as_damage(w.footprint()));
        }
    }
    mark_dirty();
    crate::ui::input::notify_focus_change(next);
}

pub fn set_focus(id: Option<u16>) {
    apply_focus(id);
}
pub fn focused_id() -> Option<u16> {
    *FOCUSED.lock()
}

fn focus_frontmost_visible() {
    let wins = WINS.lock();
    let mut next: Option<u16> = None;
    for w in wins.list.iter().rev() {
        if w.visible && !w.is_popup() {
            next = Some(w.id);
            break;
        }
    }
    drop(wins);
    apply_focus(next);
}

/// The window that has the keyboard, or whose dialog has it. `None` while
/// the desktop has it.
pub(crate) fn window_in_use() -> Option<u16> {
    let mut at = focused_id().filter(|id| *id != SHELL_WINDOW_ID)?;
    let wins = WINS.lock();
    // Each step goes to another window: a ring of dialogs ends here.
    for _ in 0..wins.list.len() {
        match wins.list.iter().find(|w| w.id == at)?.transient_for {
            Some(parent) => at = parent,
            None => break,
        }
    }
    Some(at)
}

/// The `n`th tab's window gets the keyboard, counted from 1: the first
/// terminal's tab is the first. False when there is no such tab.
pub fn focus_nth_tab(n: usize) -> bool {
    let order = open_tab_order();
    match window::presence::nth_window(&order, SHELL_WINDOW_ID, n) {
        Some(id) => {
            crate::ui::shell_palette::pick(id);
            true
        }
        None => false,
    }
}

/// The windows that have a tab, in the order of the tabs.
fn open_tab_order() -> heapless::Vec<u16, { crate::ui::shell::SHELL_MAX_WINDOWS }> {
    crate::ui::shell_feed::snapshot()
        .tab_order
        .into_iter()
        .filter(|id| *id != 0 && window_open(*id))
        .collect()
}

/// The frame after a handled key is composed whole.
pub fn compose_whole_after_key() {
    *DIRTY.lock() = true;
    *FORCE_FULL.lock() = true;
}

// --------- Window mutation helper (for terminal surface updates) ---------
pub fn with_window_mut(id: u16, mut f: impl FnMut(&mut Window) -> bool) -> bool {
    let mut wins = WINS.lock();
    for w in wins.list.iter_mut() {
        if w.id == id && !w.retired {
            let changed = f(w);
            if changed {
                *DIRTY.lock() = true;
            }
            return changed;
        }
    }
    false
}

/// Mark a rectangle as damaged (will trigger partial redraw of background + intersecting windows).
pub fn damage_rect(x: i32, y: i32, w: i32, h: i32) {
    let r = ClipRect { x, y, w, h };
    DAMAGE.lock().add(r);
    *DIRTY.lock() = true;
}

/// Compact all window client surfaces in the surface pool to free contiguous space.
/// Returns true if compaction succeeded.
pub fn compact_surfaces() -> bool {
    let mut wins = WINS.lock();
    let moved = compact_surfaces_in(&mut wins.list);
    drop(wins);
    moved
}

/// `compact_surfaces` for a caller that holds the window list.
fn compact_surfaces_in(list: &mut [Window]) -> bool {
    let mut damaged: [window::Rect; 16] = [window::Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }; 16];
    let mut damaged_len = 0usize;
    let mut backings =
        [window::surface_pool::Backing::default(); window::surface_pool::MAX_BACKINGS];
    let count = list.len();
    if count > backings.len() {
        return false;
    }
    for (slot, w) in list.iter().enumerate() {
        backings[slot] = window::surface_pool::Backing {
            offset: w.surf_off,
            width: w.surf_w,
            height: w.surf_h,
        };
    }
    if !window::surf_pool_compact(&mut backings[..count]) {
        return false;
    }
    for (slot, w) in list.iter_mut().enumerate() {
        if w.visible && damaged_len < damaged.len() {
            damaged[damaged_len] = w.rect;
            damaged_len += 1;
        }
        w.surf_off = backings[slot].offset;
    }
    for r in damaged.iter().take(damaged_len) {
        damage_rect(r.x, r.y, r.w, r.h);
    }
    if damaged_len == 0 {
        mark_dirty_tag("surf_pool_compact");
    }
    true
}

/// Dawn window id that hosts the shell.
use crate::ui::window::SHELL_WINDOW_ID;

/// Apply a shell edit in the input frame. Background telemetry refreshes may
/// be suspended while typing or dragging.
pub fn refresh_shell_composition() {
    crate::ui::shell_feed::request_refresh();
    // A window arriving or leaving ends at a redraw of the surface, and the
    // window then shows: that needs the whole surface presented.
    refresh_window_frames();
    let fx_before = window::shell_fx_active();
    let sliding_before = window::shell_sliding();
    with_window_mut(SHELL_WINDOW_ID, |win| {
        if !win.visible || !window::refresh_dynamic_surface(win) {
            return false;
        }
        // A move to the new layout that starts here leaves the surface as
        // it was; each of its frames damages what it draws (`shell_move_tick`)
        // and `shell_frame_due` keeps the frames coming.
        if !fx_before && !sliding_before && window::shell_sliding() {
            return false;
        }
        let rect = win.client_rect();
        damage_rect(rect.x, rect.y, rect.w, rect.h);
        true
    });
}

/// Draws the windows' frames anew when the look changed what they are drawn
/// with, and the empty windows' ground with them. The parts of the shell
/// moving to a new layout damage only what they cover, which need not be the
/// windows above them.
fn refresh_window_frames() {
    static DRAWN_IN: Mutex<Option<(crate::ui::shell::ShellChromeV1, crate::ui::shell::ShellThemeV1)>> =
        Mutex::new(None);
    let now = (window::window_chrome(), crate::ui::shell::shell_config().theme);
    let before = DRAWN_IN.lock().replace(now);
    if before.is_none_or(|before| before == now) {
        return;
    }
    let mut wins = WINS.lock();
    for w in wins.list.iter_mut() {
        if w.retired || w.id == SHELL_WINDOW_ID || !w.has_server_chrome() {
            continue;
        }
        // Nobody draws in an empty window: its ground is the look's.
        if SCRATCH_WINDOWS.iter().any(|(id, _)| *id == w.id) {
            w.reseed_backing();
        }
        if w.visible {
            DAMAGE.lock().add(footprint_damage(w.rect));
        }
    }
    *DIRTY.lock() = true;
}

/// Redraws Dawn for a change inside the open palette and damages only the
/// sheet: the rest of the surface is drawn again but shows the same pixels.
pub fn refresh_shell_sheet() {
    if crate::ui::shell_search::lies_over(&crate::ui::shell::shell_ui()) {
        // It is no part of the shell's surface there.
        crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("sheet"));
        return;
    }
    with_window_mut(SHELL_WINDOW_ID, |win| {
        if !win.visible || !window::refresh_dynamic_surface(win) {
            return false;
        }
        let cr = win.client_rect();
        match window::shell_shown_layout() {
            Some(layout) => {
                let sheet = crate::ui::shell::shell_palette_sheet(&layout);
                damage_rect(cr.x + sheet.x, cr.y + sheet.y, sheet.w, sheet.h);
            }
            None => damage_rect(cr.x, cr.y, cr.w, cr.h),
        }
        true
    });
}

/// Shows where the pointer is on the shell in the input frame: the regions
/// that read it are redrawn from the last sample, without taking a new one.
/// Not subject to the input-critical pause; this is the answer to the input.
pub fn refresh_shell_pointer() {
    let mut refreshed = None;
    {
        let mut wins = WINS.lock();
        if let Some(win) = wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && w.visible && !w.retired)
        {
            if let Some((dirty, _)) = window::refresh_shell_surface(win) {
                refreshed = Some((win.client_rect(), dirty));
            }
        }
    }
    let Some((cr, dirty)) = refreshed else {
        return;
    };
    if dirty.count == 0 {
        return;
    }
    let mut damage = DAMAGE.lock();
    for r in dirty.as_slice() {
        damage.add(ClipRect {
            x: cr.x + r.x,
            y: cr.y + r.y,
            w: r.w,
            h: r.h,
        });
    }
    drop(damage);
    *DIRTY.lock() = true;
}

/// Draws what moves by itself on the shell (dots that breathe, a notice
/// arriving, a wave from a press) from the values it already shows.
fn refresh_shell_ambient() {
    let mut refreshed = None;
    {
        let mut wins = WINS.lock();
        if let Some(win) = wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && w.visible && !w.retired)
        {
            if let Some(dirty) = window::refresh_shell_ambient(win) {
                refreshed = Some((win.client_rect(), dirty));
            }
        }
    }
    let Some((cr, dirty)) = refreshed else {
        return;
    };
    if dirty.count == 0 {
        return;
    }
    let mut damage = DAMAGE.lock();
    for r in dirty.as_slice() {
        damage.add(ClipRect {
            x: cr.x + r.x,
            y: cr.y + r.y,
            w: r.w,
            h: r.h,
        });
    }
    drop(damage);
    *DIRTY.lock() = true;
}

/// Takes one sample of the running system for the shell, with the window
/// list as the compositor sees it.
fn shell_feed_sample(now_ms: u64) {
    let focused = *FOCUSED.lock();
    let aside = stepped_aside();
    let mut input = crate::ui::shell_feed::ShellWindowInput {
        windows: [crate::ui::shell::ShellWindowV1::EMPTY; crate::ui::shell::SHELL_MAX_WINDOWS],
        count: 0,
        dedicated_terminal_window: false,
    };
    {
        let wins = WINS.lock();
        // Front-most first, so the list reads like a window switcher.
        for w in wins.list.iter().rev() {
            if w.retired {
                continue;
            }
            // A menu is part of its window, not a window of its own.
            if w.is_popup() {
                continue;
            }
            if w.id == terminal::TERMINAL_PRIMARY_WINDOW_ID {
                input.dedicated_terminal_window = true;
            }
            // The shell does not list the surface it is drawn on, nor a
            // docked panel: that is a part of the column, which keeps its
            // place while the program drawing it is replaced
            // (`window::panel_dock`, which announces it itself).
            if w.id == SHELL_WINDOW_ID || window::panel_dock::is_docked_window(w.id) {
                continue;
            }
            // Out of view is not closed: a tile that stepped back, a window
            // that stepped aside for another view and one behind its tab stay
            // listed.
            if !w.presence(aside.contains(&w.id)).is_open() {
                continue;
            }
            if input.count < input.windows.len() {
                input.windows[input.count] = crate::ui::shell::ShellWindowV1 {
                    id: w.id,
                    title: w.title,
                    focused: focused == Some(w.id),
                    visible: w.visible,
                    external: w.ext.is_some() || surfv2::is_active_for(w.id),
                    tiled: w.state == window::WinState::Maximized,
                };
                input.count += 1;
            }
        }
    }
    crate::ui::shell_feed::sample(now_ms, input, super::damage::diag_frame_metrics().0);
    crate::ui::shell_palette::follow_messages();
    // The saved composition comes into effect when the file system that
    // holds it is ready. The boot scene lays the shell out itself when it
    // ends, so only a running shell is drawn anew here.
    if crate::ui::shell_store::settle() && !window::shell_boot_active() {
        refresh_shell_composition();
    }
    // The tiles follow the work area. A change of the composition asks for a
    // sample at once, so they follow within a frame of the layout they see.
    reflow_tiles();
}

/// The windows that were open when the shell last looked, to tell what became
/// of them since.
static FX_SEEN: crate::util::sync::Mutex<Option<heapless::Vec<SeenWindow, 16>>> =
    crate::util::sync::Mutex::new(None);

/// Starts the arrival of a window that came into view since the last look,
/// or the leaving of one that went. One effect at a time: of several
/// changes at once the first one is shown. On a desk every window goes its
/// own way instead, also one that is put away or called back
/// (`rise_watch`). Called before windows are drawn, so that an arriving
/// window is veiled, or on its way, before its first frame.
pub fn shell_fx_watch() {
    use crate::ui::shell::ShellStandsV1;
    let mut now: heapless::Vec<SeenWindow, 16> = heapless::Vec::new();
    // Stepping aside for a view and going behind a tab, and coming back from
    // either, is no leaving and no arrival.
    let aside = stepped_aside();
    let focused = *FOCUSED.lock();
    {
        let wins = WINS.lock();
        for w in wins.list.iter() {
            if w.retired || w.is_popup() || w.id == SHELL_WINDOW_ID || tile_host(w.id) {
                continue;
            }
            let stands = if w.visible {
                ShellStandsV1::Out
            } else if w.minimized {
                ShellStandsV1::Away
            } else if aside.contains(&w.id) {
                ShellStandsV1::Aside
            } else {
                continue;
            };
            let _ = now.push(SeenWindow {
                id: w.id,
                rect: w.rect,
                title: w.title,
                chrome: w.title_h() > 0,
                stands,
                dialog: w.transient_for.is_some(),
                front: focused == Some(w.id),
            });
        }
    }
    let before = FX_SEEN.lock().replace(now.clone());
    // The first look has nothing to compare with: what is open then did
    // not just arrive.
    let Some(before) = before else {
        return;
    };
    if window::shell_boot_active() || !crate::ui::shell_feed::shell_active() {
        return;
    }
    if can_rise() {
        rise_watch(&before, &now);
        return;
    }
    // A docked panel changing hands neither arrives nor leaves
    // (`window::panel_dock`): its picture stays in place throughout.
    let came = now.iter().find(|w| {
        !before.iter().any(|old| old.id == w.id) && !window::panel_dock::quiet_window(w.id, true)
    });
    let went = before.iter().find(|w| {
        !now.iter().any(|new| new.id == w.id) && !window::panel_dock::quiet_window(w.id, false)
    });
    let Some(&SeenWindow { id, rect, title, chrome, .. }) = came.or(went) else {
        return;
    };
    let started = WINS.lock().list.iter()
        .find(|w| w.id == SHELL_WINDOW_ID && w.visible && !w.retired)
        .and_then(|shell| window::shell_fx_begin(shell, came.is_some(), id, rect, title, chrome));
    if let Some(rect) = started {
        DAMAGE.lock().add(footprint_damage(rect));
        *DIRTY.lock() = true;
    }
}

/// Draws the next frame of a window's arrival or leaving, when one runs.
/// Returns true when it does.
pub fn shell_fx_tick() -> bool {
    if !window::shell_fx_active() {
        return false;
    }
    let mut drawn = None;
    {
        let mut wins = WINS.lock();
        if let Some(win) = wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && !w.retired)
        {
            let visible = win.visible;
            if let Some((cover, ended, id)) = window::shell_fx_tick(win, !visible) {
                drawn = Some((win.client_rect(), cover, ended, id));
            }
        }
    }
    let Some((cr, cover, ended, id)) = drawn else {
        return false;
    };
    let mut damage = DAMAGE.lock();
    damage.add(ClipRect {
        x: cr.x + cover.x,
        y: cr.y + cover.y,
        w: cover.w,
        h: cover.h,
    });
    drop(damage);
    if ended && let Some(rect) = get_window_rect(id) {
        // The window itself shows from here on, with its shadow.
        DAMAGE.lock().add(footprint_damage(rect));
    }
    *DIRTY.lock() = true;
    true
}

/// When the shell was last drawn for motion of its own, and how often it
/// was since boot.
static AMBIENT_LAST_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static AMBIENT_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// How often the shell was drawn since boot for motion of its own (dots
/// that breathe, a notice arriving, a wave), without a new sample.
pub fn shell_ambient_count() -> u32 {
    AMBIENT_COUNT.load(core::sync::atomic::Ordering::Relaxed)
}

/// How long the shell's own refresh stays out of the way after an input.
const SHELL_INPUT_LULL_MS: u64 = 300;

/// True while input is arriving: the shell's refresh and the motion of its
/// values wait for a lull. The refresh rewrites a few regions in well under
/// a millisecond, so a short lull is enough to keep it out of the frame an
/// input is answered in; the long guard that heavier background work keeps
/// after a burst of slow input frames would leave the panels standing still
/// for seconds after every key.
fn shell_input_busy() -> bool {
    crate::ui::runtime::input_recent(orchestrator::monotonic_ms(), SHELL_INPUT_LULL_MS)
}

/// Draws the next frame of a move of the shell's parts to a new layout, when
/// one is running. Returns true when it is: nothing else of the shell is
/// drawn in that frame. Safe to call every time round, also while pointer
/// input holds the rest of the shell's refresh back.
pub fn shell_move_tick() -> bool {
    if !window::shell_sliding() {
        return false;
    }
    let mut drawn = None;
    {
        let mut wins = WINS.lock();
        match wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && !w.retired)
        {
            Some(win) => {
                let visible = win.visible;
                if let Some(cover) = window::shell_slide_tick(win, !visible)
                    && visible
                {
                    drawn = Some((win.client_rect(), cover));
                }
            }
            None => window::shell_slide_cancel(),
        }
    }
    if let Some((cr, cover)) = drawn {
        let mut damage = DAMAGE.lock();
        for r in cover.into_iter().filter(|r| !r.is_empty()) {
            damage.add(ClipRect {
                x: cr.x + r.x,
                y: cr.y + r.y,
                w: r.w,
                h: r.h,
            });
        }
        drop(damage);
        *DIRTY.lock() = true;
    }
    true
}

#[cfg(feature = "dawn-virgl")]
pub(crate) fn shell_light_tick() {
    let config = crate::ui::shell::shell_config();
    let animate = !window::shell_boot_active()
        && !window::shell_sliding()
        && !window::shell_fx_active()
        && !window::shell_in_motion()
        && !*DIRTY.lock()
        && !crate::ui::dawn::dawn_runtime_input_critical_background_active();
    // A desk has a sky of its own, and stands still.
    let desk = crate::ui::shell::shell_ui().desk;
    crate::drivers::virtio_gpu::update_dawn_light(
        config.glows().filter(|_| !desk),
        config.motion,
        orchestrator::monotonic_ms(),
        animate,
    );
}

/// Wakes the render queue without painting a frame during the main loop.
pub(crate) fn shell_frame_due(now: u64, pointer_critical: bool) -> bool {
    if window::shell_sliding()
        || window::shell_fx_active()
        || window::shell_flying()
        || windows_rising()
    {
        return true;
    }
    if pointer_critical {
        return false;
    }
    window::shell_boot_active()
        || window::shell_in_motion()
        || (!shell_input_busy() && crate::ui::shell_feed::sample_due(now))
        || window::shell_ambient_interval_ms(now).is_some_and(|period| {
            (period == 16 || !shell_input_busy())
                && now.saturating_sub(AMBIENT_LAST_MS.load(AtomicOrdering::Relaxed)) >= period
        })
}

/// Samples the shell feed about once per second and redraws the live values
/// on the Dawn surface. Skipped while pointer/keyboard input is critical so a
/// refresh never lands in an interactive frame.
pub fn shell_tick() {
    // The boot scene runs every frame and ends itself on input, so it is not
    // subject to the input-critical pause of the 1 Hz refresh.
    let booting = window::shell_boot_active();
    // The parts of the shell on their way to a new layout get a frame each
    // admitted tick. This move answers what the user just did, so it does
    // not wait for the input-critical pause to pass.
    if !booting && shell_move_tick() {
        return;
    }
    // A window arriving or leaving is the answer to what was just asked
    // for; it keeps its frames like a move of the layout.
    if !booting && shell_fx_tick() {
        return;
    }
    // So are the wave from a press and a notice arriving: they are drawn
    // every frame, from the last sample, also while input holds the rest of
    // the shell's refresh back.
    // Decide once for this tick. Painting a software frame can itself
    // cross the end of the input lull, but must not paint a second frame.
    let now_ms = orchestrator::monotonic_ms();
    let sample_due = crate::ui::shell_feed::sample_due(now_ms);
    if !booting && !window::shell_in_motion() {
        use core::sync::atomic::Ordering;
        let busy = crate::ui::runtime::input_recent(now_ms, SHELL_INPUT_LULL_MS);
        if window::shell_ambient_interval_ms(now_ms) == Some(16) {
            let elapsed = now_ms.saturating_sub(AMBIENT_LAST_MS.load(Ordering::Relaxed));
            if crate::ui::shell::spatial::pace::ambient_due(
                window::shell_flying(), elapsed, sample_due, busy,
            ) {
                AMBIENT_LAST_MS.store(now_ms, Ordering::Relaxed);
                AMBIENT_COUNT.fetch_add(1, Ordering::Relaxed);
                refresh_shell_ambient();
            }
            if !sample_due {
                return;
            }
        }
        if busy {
            return;
        }
    }
    if booting {
        if sample_due {
            shell_feed_sample(now_ms);
        }
        let mut stepped = None;
        {
            let mut wins = WINS.lock();
            if let Some(win) = wins
                .list
                .iter_mut()
                .find(|w| w.id == SHELL_WINDOW_ID && !w.retired)
            {
                if let Some(dirty) = window::shell_boot_tick(win) {
                    if win.visible && !dirty.as_slice().is_empty() {
                        stepped = Some((win.client_rect(), dirty));
                    }
                } else {
                    window::end_shell_animation();
                }
            } else {
                window::end_shell_animation();
            }
        }
        if let Some((cr, dirty)) = stepped {
            let mut damage = DAMAGE.lock();
            for r in dirty.as_slice() {
                damage.add(ClipRect {
                    x: cr.x + r.x,
                    y: cr.y + r.y,
                    w: r.w,
                    h: r.h,
                });
            }
            drop(damage);
            *DIRTY.lock() = true;
        }
        return;
    }
    // Values still moving to their new state advance on admitted frames.
    // Input ends the motion at once, at its final frame.
    if window::shell_in_motion() {
        let input_critical = shell_input_busy();
        let mut stepped = None;
        {
            let mut wins = WINS.lock();
            if let Some(win) = wins
                .list
                .iter_mut()
                .find(|w| w.id == SHELL_WINDOW_ID && !w.retired)
            {
                if let Some(dirty) = window::shell_motion_tick(win, input_critical || !win.visible)
                {
                    if win.visible {
                        stepped = Some((win.client_rect(), dirty));
                    }
                } else {
                    window::end_shell_animation();
                }
            } else {
                window::end_shell_animation();
            }
        }
        if let Some((cr, dirty)) = stepped {
            if dirty.count != 0 {
                let mut damage = DAMAGE.lock();
                for r in dirty.as_slice() {
                    damage.add(ClipRect {
                        x: cr.x + r.x,
                        y: cr.y + r.y,
                        w: r.w,
                        h: r.h,
                    });
                }
                drop(damage);
                *DIRTY.lock() = true;
            }
        }
        return;
    }
    if !sample_due {
        // Between samples the shell is drawn for what moves by itself:
        // dots that breathe, a notice arriving, a wave from a press. The
        // values are those of the last sample; only the motion clock moved.
        if let Some(interval) = window::shell_ambient_interval_ms(now_ms) {
            use core::sync::atomic::Ordering;
            if now_ms.saturating_sub(AMBIENT_LAST_MS.load(Ordering::Relaxed)) >= interval {
                AMBIENT_LAST_MS.store(now_ms, Ordering::Relaxed);
                AMBIENT_COUNT.fetch_add(1, Ordering::Relaxed);
                refresh_shell_ambient();
            }
        }
        return;
    }
    shell_feed_sample(now_ms);

    let t0 = rdtsc();
    let mut refreshed = None;
    {
        let mut wins = WINS.lock();
        if let Some(win) = wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && w.visible)
        {
            if let Some((dirty, total_px)) = window::refresh_shell_surface(win) {
                refreshed = Some((win.client_rect(), dirty, total_px));
            }
        }
    }
    let Some((cr, dirty, total_px)) = refreshed else {
        return;
    };
    let tsc_hz = framebuffer::hud_tsc_hz();
    let cost_us = rdtsc()
        .wrapping_sub(t0)
        .saturating_mul(1_000_000)
        .checked_div(tsc_hz)
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    crate::ui::shell_feed::note_refresh(cost_us, dirty.dirty_px, total_px);
    if dirty.count == 0 {
        return;
    }
    {
        let mut damage = DAMAGE.lock();
        for r in dirty.as_slice() {
            damage.add(ClipRect {
                x: cr.x + r.x,
                y: cr.y + r.y,
                w: r.w,
                h: r.h,
            });
        }
    }
    *DIRTY.lock() = true;
}

/// One row of `window_summaries`.
#[derive(Clone, Copy, Debug)]
pub struct WindowSummary {
    pub id: u16,
    pub title: &'static str,
    pub rect: window::Rect,
    pub visible: bool,
    pub focused: bool,
    pub external: bool,
}

/// Snapshot of the window stack, front-most first.
pub fn window_summaries(out: &mut [WindowSummary]) -> usize {
    let focused = *FOCUSED.lock();
    let wins = WINS.lock();
    let mut n = 0;
    for w in wins.list.iter().rev() {
        if w.retired {
            continue;
        }
        if w.is_popup() {
            continue;
        }
        if n >= out.len() {
            break;
        }
        out[n] = WindowSummary {
            id: w.id,
            title: w.title,
            rect: w.rect,
            visible: w.visible,
            focused: focused == Some(w.id),
            external: w.ext.is_some() || surfv2::is_active_for(w.id),
        };
        n += 1;
    }
    n
}

/// An open window as the dock has to know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenWindow {
    pub id: u16,
    pub title: &'static str,
    pub focused: bool,
    /// Behind its tab.
    pub minimized: bool,
    /// Out of view for as long as another view has the work area.
    pub aside: bool,
    /// Its program is a client.
    pub external: bool,
}

/// The open windows, the one in front first. The desktop is none of them.
pub(crate) fn open_windows() -> alloc::vec::Vec<OpenWindow> {
    let aside = stepped_aside();
    let focused = *FOCUSED.lock();
    let wins = WINS.lock();
    wins.list
        .iter()
        .rev()
        .filter(|w| w.id != SHELL_WINDOW_ID && !w.retired && !w.is_popup())
        .filter(|w| w.transient_for.is_none())
        .filter(|w| w.presence(aside.contains(&w.id)).is_open())
        .map(|w| OpenWindow {
            id: w.id,
            title: w.title,
            focused: focused == Some(w.id),
            minimized: w.minimized,
            aside: aside.contains(&w.id),
            external: w.owner.is_some(),
        })
        .collect()
}

/// What window `id` shows, no larger than `most`. `None` when it has no
/// pixels to read.
pub(crate) fn window_miniature(id: u16, most: (usize, usize)) -> Option<crate::ui::shell::Image> {
    let wins = WINS.lock();
    let w = wins.list.iter().find(|w| w.id == id && !w.retired)?;
    let small = |px: &[u32], stride: usize, from: (usize, usize)| {
        if from.0 == 0 || from.1 == 0 {
            return None;
        }
        // The side that is too long decides; a small window stays as it is.
        let (w, h) = if from.0 * most.1 > from.1 * most.0 {
            let w = from.0.min(most.0);
            (w, from.1 * w / from.0)
        } else {
            let h = from.1.min(most.1);
            (from.0 * h / from.1, h)
        };
        Some(crate::ui::shell::reduced(
            px,
            stride,
            from,
            (w.max(1), h.max(1)),
        ))
    };
    if let Some(ext) = w.ext {
        if ext.is_null() || ext.stride < ext.w || ext.h == 0 {
            return None;
        }
        // A client that draws its own frame leaves room for a shadow around
        // it: only what lies in the window is shown.
        let (drawn, own) = (w.client_rect_for(w.rect), w.rect);
        let (buffer_w, buffer_h) = (ext.w as usize, ext.h as usize);
        let (x, y) = if w.has_server_chrome() {
            (0, 0)
        } else {
            (
                (own.x - drawn.x).max(0) as usize,
                (own.y - drawn.y).max(0) as usize,
            )
        };
        if x >= buffer_w || y >= buffer_h {
            return None;
        }
        let (cols, rows) = if w.has_server_chrome() {
            (buffer_w, buffer_h)
        } else {
            (
                (own.w.max(0) as usize).min(buffer_w - x),
                (own.h.max(0) as usize).min(buffer_h - y),
            )
        };
        if rows == 0 || cols == 0 {
            return None;
        }
        let stride = ext.stride as usize;
        // Safety: a window that is not retired has its client's pool mapped
        // for as long as the list is locked, and `ext` describes it.
        let px = unsafe {
            core::slice::from_raw_parts(ext.pixels.add(y * stride + x), (rows - 1) * stride + cols)
        };
        return small(px, stride, (cols, rows));
    }
    let px = window::surf_slice(w.surf_off, w.surf_w, w.surf_h)?;
    let stride = w.surf_w.max(0) as usize;
    small(px, stride, (stride, w.surf_h.max(0) as usize))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCloseOutcome {
    /// The owning client was asked to close; it decides.
    RequestedFromClient,
    /// A DisplayOS-owned window is gone, with its place and its pixels.
    Closed,
    /// The Dawn workspace is the desktop itself and cannot be closed.
    Refused,
    NotFound,
}

/// Close a window the way its owner expects: client toplevels receive a
/// close request, DisplayOS windows leave the list, and the Dawn workspace
/// stays.
pub fn request_window_close(id: u16) -> WindowCloseOutcome {
    if id == SHELL_WINDOW_ID {
        return WindowCloseOutcome::Refused;
    }
    if get_window_rect(id).is_none() {
        return WindowCloseOutcome::NotFound;
    }
    if crate::runtime::tasks::wayland_request_toplevel_close(id) {
        return WindowCloseOutcome::RequestedFromClient;
    }
    if !close_server_window(id) {
        return WindowCloseOutcome::NotFound;
    }
    // A tile that closed gives the work area, or its pane, back.
    crate::ui::shell_palette::follow_tiles();
    WindowCloseOutcome::Closed
}

/// The one place a new display size reaches the desktop. `width`x`height` is
/// the mode the display driver now shows, inside the framebuffer reserved at
/// boot. The framebuffer's extent changes first, so everything that reads
/// `fb_size()` follows; then the shell's own window takes the whole display
/// (its layout is a function of that window's surface), windows left outside
/// come back into view, Wayland outputs learn the mode, and the next frame is
/// drawn whole. Tiles follow in the shell's next sample (`reflow_tiles`).
/// A scale factor, once the display has one, belongs here beside the size.
pub fn display_mode_changed(width: u32, height: u32) {
    framebuffer::set_display_mode(width, height);
    let Some((fbw, fbh)) = framebuffer::fb_size() else {
        return;
    };
    let (fbw, fbh) = (fbw as i32, fbh as i32);
    force_direct_scanout_off("display_mode");
    let shell_rect = window::Rect {
        x: -1,
        y: -TITLE_BAR_H - 1,
        w: fbw + 2,
        h: fbh + TITLE_BAR_H + 2,
    };
    let mut shell_resized = true;
    for attempt in 0..2 {
        let mut wins = WINS.lock();
        let Some(w) = wins
            .list
            .iter_mut()
            .find(|w| w.id == SHELL_WINDOW_ID && !w.retired)
        else {
            break;
        };
        if w.rect == shell_rect {
            break;
        }
        let mut candidate = *w;
        candidate.rect = shell_rect;
        let client = candidate.client_rect_for(shell_rect);
        shell_resized = window::surface_realloc(&mut candidate, client.w, client.h);
        if shell_resized {
            *w = candidate;
            w.held = None;
            break;
        }
        drop(wins);
        if attempt == 1 || !compact_surfaces() {
            break;
        }
    }
    // A window whose title lay beyond the new edge could not be reached.
    {
        let mut wins = WINS.lock();
        for w in wins.list.iter_mut() {
            if w.id == SHELL_WINDOW_ID || w.retired || !w.visible {
                continue;
            }
            let x = w.rect.x.min(fbw - 96).max(-(w.rect.w - 96).max(0));
            let y = w.rect.y.min(fbh - 96).max(0);
            if (x, y) != (w.rect.x, w.rect.y) {
                w.rect.x = x;
                w.rect.y = y;
                w.held = None;
            }
        }
    }
    crate::serial_println!(
        "[GUI] display mode {}x{} shell_window_resized={}",
        fbw,
        fbh,
        shell_resized
    );
    crate::runtime::tasks::wayland_display_mode_changed();
    window::shell_backdrop_changed();
    force_full_next_tag("display_mode");
    mark_dirty_tag("display_mode");
}
