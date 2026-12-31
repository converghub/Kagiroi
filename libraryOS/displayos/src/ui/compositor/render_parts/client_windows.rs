// Windows whose pixels a client draws: what its commits show and where, its
// popups, and who of them takes the pointer and the keyboard.

/// Where a window goes when its client commits it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ClientPlace {
    /// Where it stands.
    Keep,
    /// It opens: its top left goes here.
    At(i32, i32),
    /// It is resized from `start`: the edges not carried stay there.
    Anchored {
        start: window::Rect,
        left: bool,
        top: bool,
    },
}

/// What a client's commit shows.
pub(crate) struct ClientCommit {
    pub surface: crate::ui::surface::ExternalSurfaceRef,
    pub frame: window::client_frame::ClientFrame,
    /// What of the buffer changed, in its own pixels; `None` is all of it.
    pub damage: Option<window::Rect>,
    /// The client has drawn the size it was asked for last.
    pub settled: bool,
    pub place: ClientPlace,
    pub provenance: Option<abi::klog2::DawnSurfaceCommit>,
}

/// Shows what a client committed, in one step: its buffer, the window's size
/// and its place change together, so no frame shows one without the others.
pub(crate) fn commit_client_window(
    owner: window::ownership::WindowLease,
    commit: ClientCommit,
) -> bool {
    let mut wins = WINS.lock();
    let Some(w) = wins
        .list
        .iter_mut()
        .find(|w| w.id == owner.id() && !w.retired && w.owner == Some(owner))
    else {
        return false;
    };
    let before = w.footprint();
    let before_client = w.client_rect();
    let had_buffer = w.ext.is_some();
    w.ext = Some(commit.surface);
    w.frame = commit.frame;
    w.wayland_commit = commit.provenance;
    if commit.settled {
        w.held = None;
    }
    let (vw, vh) = commit.frame.visible_size();
    if w.held.is_none() && w.state == window::WinState::Normal {
        let (x, y) = match commit.place {
            ClientPlace::Keep => (w.rect.x, w.rect.y),
            ClientPlace::At(x, y) => (x, y),
            ClientPlace::Anchored { start, left, top } => {
                window::client_frame::anchored_origin(start, left, top, (vw, vh))
            }
        };
        w.rect = window::Rect { x, y, w: vw, h: vh };
    }
    // A window out of sight changes nothing on the screen.
    if !w.visible {
        return true;
    }
    let after = w.footprint();
    let mut damage = DAMAGE.lock();
    let client = w.client_rect();
    if had_buffer && before == after && before_client == client {
        let d = commit.damage.unwrap_or(window::Rect {
            x: 0,
            y: 0,
            w: client.w,
            h: client.h,
        });
        let changed = ClipRect {
            x: client.x + d.x,
            y: client.y + d.y,
            w: d.w,
            h: d.h,
        };
        let client = ClipRect {
            x: client.x,
            y: client.y,
            w: client.w,
            h: client.h,
        };
        let Some(changed) = intersect_clip(changed, client) else {
            return true;
        };
        damage.add(changed);
    } else {
        damage.add(union(before, after));
    }
    *DIRTY.lock() = true;
    true
}

/// A client's window as the desktop has it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClientWindowState {
    /// Where the window is drawn, without the client's margin.
    pub shown: window::Rect,
    pub visible: bool,
    pub maximized: bool,
    pub focused: bool,
}

pub(crate) fn client_window_state(
    owner: window::ownership::WindowLease,
) -> Option<ClientWindowState> {
    let focused = *FOCUSED.lock();
    let wins = WINS.lock();
    let w = wins
        .list
        .iter()
        .find(|w| w.id == owner.id() && !w.retired && w.owner == Some(owner))?;
    Some(ClientWindowState {
        shown: w.shown_rect(),
        visible: w.visible,
        maximized: w.state == window::WinState::Maximized,
        focused: focused == Some(w.id),
    })
}

/// Where the buffer of a client's window begins on the screen.
pub(crate) fn client_buffer_origin(owner: window::ownership::WindowLease) -> Option<(i32, i32)> {
    WINS.lock()
        .list
        .iter()
        .find(|w| w.id == owner.id() && !w.retired && w.owner == Some(owner))
        .map(|w| {
            let client = w.client_rect();
            (client.x, client.y)
        })
}

/// The edges of a client's window that the pointer at (x, y) is on, where
/// the client takes it to resize the window.
pub(crate) fn client_handle_at(x: i32, y: i32) -> Option<window::geometry::FrameEdges> {
    let palette = crate::ui::shell_palette::hides_windows();
    let wins = WINS.lock();
    let w = wins
        .list
        .iter()
        .rev()
        .find(|w| w.visible_in_workspace(palette) && w.takes_pointer(x, y))?;
    if w.owner.is_none() || w.is_popup() || w.state != window::WinState::Normal {
        return None;
    }
    let edges = w.frame.handle_at(w.shown_rect(), x, y);
    edges.any().then_some(edges)
}

/// The client's window that has the keyboard. None while the palette, an open
/// menu or a window being arranged has it.
pub(crate) fn keyboard_client() -> Option<window::ownership::WindowLease> {
    if crate::ui::input::desktop_has_keys() {
        return None;
    }
    let focused = (*FOCUSED.lock())?;
    let wins = WINS.lock();
    let w = wins.list.iter().find(|w| w.id == focused)?;
    if w.retired || !w.visible || w.ext.is_none() {
        return None;
    }
    w.owner
}

/// The area a client's window opens in: the shell's work area, between its
/// bars and columns, or the screen while the shell is not shown.
pub(crate) fn client_work_area() -> window::Rect {
    shell_tile_rect()
        .or_else(desktop_work_area)
        .or_else(|| {
            framebuffer::fb_size().map(|(w, h)| window::Rect {
                x: 0,
                y: 0,
                w: w as i32,
                h: h as i32,
            })
        })
        .unwrap_or(window::Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        })
}

/// Where a new window of `size` opens in the work area, among the windows
/// that stand there or come back with it.
pub(crate) fn opening_place(size: (i32, i32), own: u16) -> (i32, i32) {
    let aside = stepped_aside();
    let others: alloc::vec::Vec<window::Rect> = WINS
        .lock()
        .list
        .iter()
        .rev()
        .filter(|w| w.id != own && w.id != SHELL_WINDOW_ID && !w.retired && !w.is_popup())
        .filter(|w| !w.minimized && w.state == window::WinState::Normal)
        .filter(|w| w.visible || aside.contains(&w.id))
        .map(|w| w.rect)
        .collect();
    let gap = crate::ui::shell::shell_scale().px(12);
    window::client_frame::opening_place(client_work_area(), size, &others, gap)
}

/// Opens the window of a client's popup above every other, for the window
/// `parent`. Neither the focus nor the order of the windows changes.
pub(crate) fn open_client_popup(
    owner: window::ownership::WindowLease,
    parent: window::ownership::WindowLease,
    rect: window::Rect,
) -> bool {
    if !ensure_window_with_owner(owner.id(), rect, "", Some(owner)) {
        return false;
    }
    let mut wins = WINS.lock();
    let Some(at) = wins
        .list
        .iter()
        .position(|w| w.id == owner.id() && w.owner == Some(owner))
    else {
        return false;
    };
    let mut w = wins.list.remove(at);
    w.popup_of = Some(parent.id());
    w.visible = true;
    let _ = wins.list.push(w);
    *DIRTY.lock() = true;
    true
}

/// The popups lie above every window, in the order they were opened in.
fn raise_popups(list: &mut heapless::Vec<Window, MAX_WINDOWS>) {
    let mut at = 0;
    for _ in 0..list.len() {
        if list[at].is_popup() {
            let popup = list.remove(at);
            let _ = list.push(popup);
        } else {
            at += 1;
        }
    }
}

/// Whether window `id` is a dialog of `of`, or of one of its dialogs.
fn lies_over(list: &[Window], id: u16, of: u16) -> bool {
    let mut at = id;
    // Each step goes to another window: a ring of them ends here.
    for _ in 0..list.len() {
        match list
            .iter()
            .find(|w| w.id == at)
            .and_then(|w| w.transient_for)
        {
            Some(parent) if parent == of => return true,
            Some(parent) => at = parent,
            None => return false,
        }
    }
    false
}

/// The dialogs of window `id`, which was just raised, lie above it still, in
/// the order they had.
fn raise_dialogs(list: &mut heapless::Vec<Window, MAX_WINDOWS>, id: u16) {
    let mut at = 0;
    for _ in 0..list.len() {
        if list[at].id != id && lies_over(list, list[at].id, id) {
            let dialog = list.remove(at);
            let _ = list.push(dialog);
        } else {
            at += 1;
        }
    }
}

/// Makes a client's window a dialog of another of its windows, or of none.
pub(crate) fn set_client_parent(
    owner: window::ownership::WindowLease,
    parent: Option<window::ownership::WindowLease>,
) {
    let mut wins = WINS.lock();
    if let Some(w) = wins
        .list
        .iter_mut()
        .find(|w| w.id == owner.id() && !w.retired && w.owner == Some(owner))
    {
        w.transient_for = parent.map(|p| p.id()).filter(|p| *p != owner.id());
    }
}

/// Puts a client's window away as its own minimize button asks, the way the
/// shell does it (`minimize_window`): only hidden, it would pass for a window
/// that was closed, and have no place in the dock to come back from.
pub(crate) fn minimize_client_window(owner: window::ownership::WindowLease) {
    if client_window_state(owner).is_some_and(|w| w.visible) {
        let _ = minimize_window(owner.id());
    }
}
