// Spatial navigation temporarily covers the user's layout. Keep the actual
// windows in the compositor and retain only identities and view state.
type SpatialWindow = (u16, Option<window::ownership::WindowLease>);

struct SpatialDesktop {
    view: crate::ui::shell::spatial::Desktop,
    tiles: alloc::vec::Vec<SpatialWindow>,
    floats: alloc::vec::Vec<SpatialWindow>,
    focused: Option<SpatialWindow>,
}
static SPATIAL_DESKTOP: crate::util::sync::Mutex<Option<SpatialDesktop>> =
    crate::util::sync::Mutex::new(None);

/// Explicit hide, minimize and close forget the identity. Only the
/// compositor's own temporary cover may preserve a pending composition.
pub(crate) fn memo_covered_by_city() -> bool {
    SPATIAL_DESKTOP.lock().as_ref().is_some_and(|desk| {
        let memo = (MEMO_WINDOW, None);
        desk.floats.contains(&memo) || desk.tiles.contains(&memo)
    })
}

/// Only a trip that actually covered the focused Memo, or the files, can
/// return keys to it.
pub(crate) fn city_from_own_window() -> bool {
    SPATIAL_DESKTOP.lock().as_ref().is_some_and(|desk| {
        [MEMO_WINDOW, FILES_WINDOW].into_iter().any(|id| {
            let own = (id, None);
            desk.focused == Some(own) && (desk.floats.contains(&own) || desk.tiles.contains(&own))
        })
    })
}

fn forget_spatial_window(id: u16) {
    if let Some(desk) = SPATIAL_DESKTOP.lock().as_mut() {
        desk.tiles.retain(|w| w.0 != id);
        desk.floats.retain(|w| w.0 != id);
        if desk.focused.is_some_and(|w| w.0 == id) {
            desk.focused = None;
        }
    }
}

/// Only painting may still see a departing window. The workspace, seats
/// and client presentation contracts all keep using its real visibility.
/// Match the original lease again under WINS. No pixels or mappings outlive
/// this draw. Returning windows have already regained their own visibility.
fn departing_windows(wins: &[Window]) -> (alloc::vec::Vec<Window>, Option<u16>) {
    let mut covered = alloc::vec::Vec::new();
    let mut focus = None;
    {
        let desk = SPATIAL_DESKTOP.lock();
        if let Some(desk) = desk.as_ref() {
            for w in wins {
                if w.visible
                    || w.retired
                    || w.minimized
                    || w.is_popup()
                    || window::shell_fx_veils(w.id)
                {
                    continue;
                }
                let identity = (w.id, w.owner);
                let records = match w.state {
                    window::WinState::Maximized => &desk.tiles,
                    window::WinState::Normal => &desk.floats,
                };
                if !records.contains(&identity) || covered.try_reserve(1).is_err() {
                    continue;
                }
                // Software chrome, shadows and client painting all require
                // visibility. Only this borrowed paint list may see a visible
                // copy. It cannot represent a new client presentation.
                covered.push(Window {
                    visible: true,
                    wayland_commit: None,
                    ..*w
                });
                if desk.focused == Some(identity) {
                    focus = Some(w.id);
                }
            }
        }
    }
    (covered, focus)
}

pub(crate) fn cover_desktop(ui: &crate::ui::shell::ShellUiV1) {
    let focus = focused_id();
    let mut desk = SpatialDesktop {
        view: crate::ui::shell::spatial::Desktop::retain(ui),
        tiles: alloc::vec::Vec::new(),
        floats: alloc::vec::Vec::new(),
        focused: None,
    };
    {
        let wins = WINS.lock();
        for w in wins
            .list
            .iter()
            .filter(|w| !w.retired && w.visible && !w.minimized)
        {
            if Some(w.id) == focus {
                desk.focused = Some((w.id, w.owner));
            }
            if !tile_host(w.id) {
                match w.state {
                    window::WinState::Maximized => desk.tiles.push((w.id, w.owner)),
                    window::WinState::Normal if !w.is_popup() => desk.floats.push((w.id, w.owner)),
                    _ => {}
                }
            }
        }
    }
    for &(id, _) in &desk.tiles {
        let _ = show_window(id, false);
    }
    *SPATIAL_DESKTOP.lock() = Some(desk);
}

pub(crate) fn uncover_desktop(ui: &mut crate::ui::shell::ShellUiV1) -> Option<SpatialWindow> {
    let mut desk = SPATIAL_DESKTOP.lock().take()?;
    if !ui.spatial.returning {
        // The user explicitly chose another view or tab.
        return None;
    }
    desk.tiles.retain(|&(id, owner)| {
        let valid = WINS.lock().list.iter().any(|w| {
            w.id == id
                && w.owner == owner
                && !w.retired
                && !w.minimized
                && w.state == window::WinState::Maximized
        });
        valid && show_window(id, true)
    });
    desk.view
        .restore(ui, &crate::ui::shell::shell_config(), |id| {
            desk.tiles.iter().any(|w| w.0 == id)
        });
    desk.focused
}

pub(crate) fn restore_desktop_focus((id, owner): SpatialWindow) {
    let valid = WINS
        .lock()
        .list
        .iter()
        .any(|w| w.id == id && w.owner == owner && w.visible && !w.retired && !w.minimized);
    if valid {
        set_focus(Some(id));
    }
}
