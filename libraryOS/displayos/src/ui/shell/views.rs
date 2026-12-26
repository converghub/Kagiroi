//! What the shell offers beside the terminal: the rail at the left edge
//! that changes what the work area shows, the tabs in the top bar that name
//! the terminal and the open windows, and the views that take the terminal's
//! place — the open windows, the system's measurements and the processes.
//!
//! Geometry, hit testing and drawing are pure functions of the layout and
//! the snapshot, and share their rectangles.

use super::boot;
use super::dots;
use super::format::{self, ShellText};
use super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::paint::{self, Rgb, Surface};
use super::panels;
use super::pointer::{ShellHitV1, ShellViewV1};
use super::processes::{self, ShellProcessV1};
use super::snapshot::{ShellSnapshotV1, ShellStartupV1, ShellWindowV1};
use super::widgets::{self, Icon, Touch};

const RAIL_BUTTON: i32 = 36;
const RAIL_STEP: i32 = 44;
/// Most tabs the bar shows beside the terminal's: as many as there are
/// windows, so that the nth tab (Alt+1..9) is one that can be seen while
/// there is room for it.
const WINDOW_TABS: usize = super::snapshot::SHELL_MAX_WINDOWS;
const TAB_H: i32 = 26;
const VIEW_PAD: i32 = 22;
const CARD_H: i32 = 92;
const CARD_GAP: i32 = 12;

// ---- rail ---------------------------------------------------------------------

fn rail_button(layout: &ShellLayoutV1, at: usize) -> ShellRect {
    ShellRect {
        x: layout.rail.x + (layout.rail.w - RAIL_BUTTON) / 2,
        y: layout.rail.y + 8 + at as i32 * RAIL_STEP,
        w: RAIL_BUTTON,
        h: RAIL_BUTTON,
    }
}

/// The button at the foot of the rail that starts and ends editing.
fn rail_customize(layout: &ShellLayoutV1) -> ShellRect {
    ShellRect {
        x: layout.rail.x + (layout.rail.w - RAIL_BUTTON) / 2,
        y: layout.rail.bottom() - 8 - RAIL_BUTTON,
        w: RAIL_BUTTON,
        h: RAIL_BUTTON,
    }
}

const fn view_icon(view: ShellViewV1) -> Icon {
    match view {
        ShellViewV1::Terminal => Icon::Terminal,
        ShellViewV1::Windows | ShellViewV1::Tile => Icon::Windows,
        ShellViewV1::System => Icon::Pulse,
        ShellViewV1::Processes => Icon::Processes,
        ShellViewV1::Task => Icon::Note,
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellViewV1::Reader => Icon::Motion(true),
        ShellViewV1::Settings => Icon::Gear,
        ShellViewV1::Updates => Icon::Parcel,
        ShellViewV1::Parts => Icon::Tiles,
        ShellViewV1::City => Icon::City,
    }
}

/// What the rail shows of a snapshot.
pub(super) fn rail_state(
    snap: &ShellSnapshotV1,
) -> (ShellViewV1, bool, bool, ShellHitV1, ShellHitV1) {
    let own = |hit: ShellHitV1| match hit {
        ShellHitV1::View(_) | ShellHitV1::Customize => hit,
        _ => ShellHitV1::None,
    };
    (
        snap.ui.view,
        snap.ui.edit,
        snap.update_waits,
        own(snap.ui.hover),
        own(snap.ui.pressed),
    )
}

fn rail_views(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> impl Iterator<Item = ShellViewV1> {
    let views = ShellViewV1::ALL
        .into_iter()
        .chain((snap.ui.view == ShellViewV1::Task).then_some(ShellViewV1::Task));
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    let views = views.chain(
        (snap.reader.phase != super::reader_model::Phase::Closed).then_some(ShellViewV1::Reader),
    );
    let bottom = if layout.is_compact() {
        layout.rail.bottom()
    } else {
        rail_customize(layout).y
    };
    let room = rail_button(layout, views.clone().count()).bottom() + 4 <= bottom;
    views.chain(room.then_some(ShellViewV1::City))
}

pub(super) fn draw_rail(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    if layout.rail.is_empty() {
        return;
    }
    let th = surface.th;
    for (at, view) in rail_views(layout, snap).enumerate() {
        let r = rail_button(layout, at);
        let touch = snap.ui.touch(ShellHitV1::View(view));
        // A spatial surface can be composited above the retained terminal
        // layout. The snapshot identifies what is visible on the rail.
        let shown = snap.ui.view == view;
        if shown {
            paint::fill_round_rect(surface, r, 9, th.line, 22 + touch.wash() / 2);
        } else if touch != Touch::Rest {
            paint::fill_round_rect(surface, r, 9, th.line, touch.wash());
        }
        let ink = if shown || touch != Touch::Rest {
            th.ink
        } else {
            th.ink_faint
        };
        widgets::icon(
            surface,
            view_icon(view),
            r.x + r.w / 2,
            r.y + r.h / 2 + i32::from(touch == Touch::Pressed),
            ink,
        );
        if view == ShellViewV1::Updates && snap.update_waits {
            let (x, y) = ((r.right() - 8) as f32, (r.y + 8) as f32);
            paint::fill_circle(surface, x, y, 5.0, th.bar, 255);
            paint::fill_circle(surface, x, y, 3.4, live, 255);
        }
    }
    // A compact display has no column to edit.
    if layout.is_compact() {
        return;
    }
    let r = rail_customize(layout);
    let touch = snap.ui.touch(ShellHitV1::Customize);
    let (ink, cx, cy) = widgets::tool_button(surface, r, touch, snap.ui.edit.then_some(live));
    widgets::icon(surface, Icon::Tiles, cx, cy, ink);
}

// ---- tabs ---------------------------------------------------------------------

fn windows(snap: &ShellSnapshotV1) -> &[ShellWindowV1] {
    &snap.windows[..(snap.window_count as usize).min(snap.windows.len())]
}

/// How many windows are open, the terminal's among them: what the Windows
/// panel and the windows view say.
pub(super) fn open_count(snap: &ShellSnapshotV1) -> u32 {
    windows(snap).len() as u32 + 1
}

/// The windows in the order of their tabs: those the snapshot orders, then
/// the others as they are listed.
fn tab_windows(snap: &ShellSnapshotV1) -> impl Iterator<Item = &ShellWindowV1> + '_ {
    let list = windows(snap);
    let ordered = snap
        .tab_order
        .iter()
        .filter(|id| **id != 0)
        .filter_map(move |id| list.iter().find(|window| window.id == *id));
    let others = list
        .iter()
        .filter(move |window| !snap.tab_order.contains(&window.id));
    ordered.chain(others)
}

/// The order of the tabs after the user moved `tab` to where `before`
/// stood (`None`: to the end): the ids of all windows, the moved one in its
/// new place. Unchanged when either is not a window's tab.
pub fn shell_tab_order_moved(
    snap: &ShellSnapshotV1,
    tab: u16,
    before: Option<u16>,
) -> [u16; super::snapshot::SHELL_MAX_WINDOWS] {
    let mut order = [0u16; super::snapshot::SHELL_MAX_WINDOWS];
    let mut n = 0;
    for window in tab_windows(snap) {
        if n < order.len() {
            order[n] = window.id;
            n += 1;
        }
    }
    let at = |id: u16| order[..n].iter().position(|other| *other == id);
    let Some(from) = at(tab) else {
        return order;
    };
    let to = match before {
        Some(other) => match at(other) {
            Some(to) => to,
            None => return order,
        },
        None => n - 1,
    };
    if from < to {
        order[from..=to].rotate_left(1);
    } else {
        order[to..=from].rotate_right(1);
    }
    order
}

/// The tab the pointer carries: a window's, from the press on it until the
/// button comes up.
pub(super) fn carried_tab(snap: &ShellSnapshotV1) -> Option<u16> {
    match snap.ui.pressed {
        ShellHitV1::Tab(tab) => tab,
        _ => None,
    }
}

/// Where tab `tab` stands in the row and what it says, while the row has
/// it: what a carried tab's ghost is drawn from.
pub(super) fn tab_place<'a>(
    layout: &ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
    tab: Option<u16>,
) -> Option<(ShellRect, &'a str)> {
    tabs(layout, snap)
        .find(|(other, ..)| *other == tab)
        .map(|(_, r, label)| (r, label))
}

/// A carried tab as it follows the pointer, at `r`: lifted off the bar,
/// with the dot that says how its window is doing and its label, as the
/// row draws them.
pub(super) fn draw_tab_ghost(
    surface: &mut Surface<'_>,
    r: ShellRect,
    tab: Option<u16>,
    label: &str,
    snap: &ShellSnapshotV1,
) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, 7, paint::mix(th.bar, th.line, 0.08), 240);
    paint::stroke_round_rect(surface, r, 7, th.line, 64);
    let cy = r.y + r.h / 2;
    let shown = tab.is_none_or(|id| {
        windows(snap)
            .iter()
            .any(|window| window.id == id && window.visible)
    });
    let state = match (tab, shown) {
        (None, _) => th.cool(),
        (Some(_), true) => th.ok,
        (Some(_), false) => th.ink_dim,
    };
    dots::dot(
        surface,
        (r.x + 11) as f32 + 0.5,
        cy as f32 + 0.5,
        2.0,
        state,
        1.0,
    );
    let tail = if tab.is_some() { TAB_CLOSE } else { 12 };
    let _ = paint::text(
        surface,
        r.x + TAB_LEAD,
        th.text_top(cy, 12),
        th.text(12, th.ink),
        label,
        r.w - TAB_LEAD - tail + 6,
    );
}

/// What letting a carried tab go right now would do, as far as the status
/// bar says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    /// Nothing the bar has to say: the tab is over the tabs or nowhere.
    Elsewhere,
    /// Its window closes.
    Close,
    /// What it names goes into the work area: into a new pane on that
    /// side of the pane it is over, or in that pane's place.
    Pane(Option<super::panes::ShellSplitSideV1>),
}

/// True while the terminal has the keyboard: no window has it.
pub(super) fn terminal_has_keyboard(snap: &ShellSnapshotV1) -> bool {
    !windows(snap).iter().any(|window| window.focused)
}

/// What the pointer carries, as the status bar shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Carry {
    /// A tab (the terminal's is `None`), and what letting it go would do.
    Tab(Option<u16>, Landing),
    /// A boundary between panes, and the share its first part would get.
    Boundary(Option<u16>),
}

/// What the status bar shows of what the pointer carries.
pub(super) fn carry_state(snap: &ShellSnapshotV1) -> Option<Carry> {
    match snap.ui.pressed {
        ShellHitV1::Tab(tab) => Some(Carry::Tab(
            tab,
            match snap.ui.hover {
                ShellHitV1::CloseBand => Landing::Close,
                ShellHitV1::Zone { side, .. } => Landing::Pane(side),
                _ => Landing::Elsewhere,
            },
        )),
        // The bar says the share in whole percent, and is drawn again only
        // when that number changes, not for every pixel the pointer moves.
        ShellHitV1::Divider(_) => Some(Carry::Boundary(match snap.ui.hover {
            ShellHitV1::DividerAt(_, share) => Some((share + 5) / 10 * 10),
            _ => None,
        })),
        // A boundary the pointer rests on says that it can be carried.
        ShellHitV1::None if matches!(snap.ui.hover, ShellHitV1::Divider(_)) => {
            Some(Carry::Boundary(None))
        }
        _ => None,
    }
}

/// Room a tab gives the dot that says how its window is doing.
const TAB_LEAD: i32 = 21;
/// Room at a window tab's right end, where its close mark shows.
const TAB_CLOSE: i32 = 18;
/// The plus after the last tab.
const PLUS_W: i32 = 26;
/// The row of the top bar's dots that the light of the chosen tab lies on.
const LIGHT_Y: i32 = TOP_H - 6;

/// The strip of the top bar the tabs stand in: after the mark, before the
/// state tag.
pub(super) fn tabs_rect(layout: &ShellLayoutV1) -> ShellRect {
    // Right after the mark: the top bar carries no name.
    let x = panels::region_rect(layout, panels::REGION_MARK).right() + 14;
    let end = panels::region_rect(layout, panels::REGION_MAC).x - 12;
    ShellRect {
        x,
        y: (TOP_H - TAB_H) / 2,
        w: (end - x).max(0),
        h: TAB_H,
    }
}

/// What the tabs draw in: their strip and the row of dots under it.
pub(super) fn tabs_region(layout: &ShellLayoutV1) -> ShellRect {
    let strip = tabs_rect(layout);
    ShellRect {
        y: 4,
        h: TOP_H - 8,
        ..strip
    }
}

/// The tabs, left to right: the terminal's, then one for each window while
/// there is room beside the plus. Each with the label it shows.
fn tabs<'a>(
    layout: &ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
) -> impl Iterator<Item = (Option<u16>, ShellRect, &'a str)> + 'a {
    let strip = tabs_rect(layout);
    let style = layout.theme.text(12, [0; 3]);
    let mut x = strip.x;
    let labels = core::iter::once((None, super::SHELL_TERMINAL_TITLE)).chain(
        tab_windows(snap)
            .take(WINDOW_TABS)
            .map(|window| (Some(window.id), window.title)),
    );
    labels.map_while(move |(id, label)| {
        // The terminal cannot be closed and keeps no room for the mark.
        let tail = if id.is_some() { TAB_CLOSE } else { 12 };
        let w = (paint::measure(label, style) + TAB_LEAD + tail).clamp(60, 184);
        if x + w > strip.right() - PLUS_W - 4 {
            return None;
        }
        let r = ShellRect {
            x,
            y: strip.y,
            w,
            h: strip.h,
        };
        x += w + 4;
        Some((id, r, label))
    })
}

/// The plus that opens a window, after the last tab.
fn plus_rect(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> ShellRect {
    let strip = tabs_rect(layout);
    let x = tabs(layout, snap)
        .last()
        .map_or(strip.x, |(_, r, _)| r.right() + 4);
    if x + PLUS_W > strip.right() {
        return ShellRect::EMPTY;
    }
    ShellRect {
        x,
        y: strip.y,
        w: PLUS_W,
        h: strip.h,
    }
}

/// The close mark of a window's tab, at its right end.
fn close_rect(tab: ShellRect) -> ShellRect {
    ShellRect {
        x: tab.right() - TAB_CLOSE,
        w: TAB_CLOSE,
        ..tab
    }
}

/// What a button at the right end of a window's title band does, by the
/// mark it shows. The close mark is the one a window's tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWindowMarkV1 {
    /// A short level line: the window goes behind its tab.
    Minimize,
    /// A small square: the window becomes a tile, or floats again.
    Maximize,
    /// A cross: the window closes.
    Close,
}

impl ShellWindowMarkV1 {
    /// Left to right, as the buttons stand at the end of the band.
    pub const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];
}

/// The mark centered at (`x`, `y`): thin round strokes in `ink`, no fill,
/// in the line the shell draws its marks with.
pub(super) fn window_mark(
    surface: &mut Surface<'_>,
    mark: ShellWindowMarkV1,
    (x, y): (f32, f32),
    ink: Rgb,
    alpha: u8,
) {
    match mark {
        ShellWindowMarkV1::Minimize => {
            paint::line(surface, (x - 3.5, y), (x + 3.5, y), 1.3, ink, alpha);
        }
        ShellWindowMarkV1::Maximize => {
            // Six pixels across, centered where the cross is, with the
            // small rounded corners of the shell's cards.
            let square = ShellRect {
                x: libm::floorf(x) as i32 - 3,
                y: libm::floorf(y) as i32 - 3,
                w: 6,
                h: 6,
            };
            paint::stroke_round_rect(surface, square, 2, ink, alpha);
        }
        ShellWindowMarkV1::Close => {
            paint::line(
                surface,
                (x - 3.0, y - 3.0),
                (x + 3.0, y + 3.0),
                1.3,
                ink,
                alpha,
            );
            paint::line(
                surface,
                (x + 3.0, y - 3.0),
                (x - 3.0, y + 3.0),
                1.3,
                ink,
                alpha,
            );
        }
    }
}

/// `window_mark` on the pixels of a title band, `w` x `h` XRGB, for the
/// window manager, which draws its windows' bands itself.
pub fn draw_window_mark(
    buf: &mut [u32],
    w: usize,
    h: usize,
    mark: ShellWindowMarkV1,
    center: (f32, f32),
    ink: Rgb,
    alpha: u8,
) {
    // The band and the mark's center come in device pixels; the mark is
    // drawn in units around the same point.
    let Some(mut surface) = Surface::over(buf, w, h, super::theme::ShellThemeV1::MIDNIGHT) else {
        return;
    };
    let quarters = super::scale::shell_scale().quarters() as f32;
    let center = (center.0 * 4.0 / quarters, center.1 * 4.0 / quarters);
    window_mark(&mut surface, mark, center, ink, alpha);
}

/// The title of a window on the pixels of its title band, `w` x `h` XRGB: in
/// the middle of the band, in the look's typeface and size, and clear of the
/// buttons, which begin at `buttons`.
pub fn draw_window_title(
    buf: &mut [u32],
    w: usize,
    h: usize,
    th: super::theme::ShellThemeV1,
    title: &str,
    ink: Rgb,
    buttons: i32,
) {
    // The band and where its buttons begin come in device pixels; the
    // title is set in units on the same band.
    let Some(mut surface) = Surface::over(buf, w, h, th) else {
        return;
    };
    let (w, h) = (surface.w as i32, surface.h as i32);
    let buttons = super::scale::shell_scale().units(buttons);
    let style = th.text(13, ink);
    let room = (buttons - 16).max(0);
    let text_w = paint::measure(title, style);
    let x = ((w - text_w) / 2).clamp(10, (room - text_w).max(10));
    let _ = paint::text(
        &mut surface,
        x,
        th.text_top(h / 2, 13),
        style,
        title,
        room - x,
    );
}

/// Where the light of a tab lies: its center and the half width of its core.
fn light_span(tab: ShellRect) -> (f32, f32) {
    (
        tab.x as f32 + tab.w as f32 / 2.0,
        (tab.w as f32 / 2.0 - 10.0).max(4.0),
    )
}

/// The tab of whatever has the keyboard: a window's, or the terminal's.
fn chosen(snap: &ShellSnapshotV1) -> Option<u16> {
    tab_windows(snap)
        .take(WINDOW_TABS)
        .find(|window| window.focused)
        .map(|window| window.id)
}

/// What the tabs show of a snapshot.
pub(super) fn tabs_state(
    snap: &ShellSnapshotV1,
) -> (
    &[ShellWindowV1],
    [u16; super::snapshot::SHELL_MAX_WINDOWS],
    ShellHitV1,
    ShellHitV1,
) {
    let own = |hit: ShellHitV1| match hit {
        ShellHitV1::Tab(_) | ShellHitV1::TabClose(_) | ShellHitV1::NewTab => hit,
        _ => ShellHitV1::None,
    };
    (
        windows(snap),
        snap.tab_order,
        own(snap.ui.hover),
        own(snap.ui.pressed),
    )
}

/// One tab as a frame shows it: where it stands and how much of it is there.
#[derive(Clone, Copy)]
struct TabView<'a> {
    tab: Option<u16>,
    r: ShellRect,
    label: &'a str,
    /// 0..1: a tab that just opened comes in, one that closed goes out.
    presence: f32,
    /// False for a tab that is on its way out: it shows nothing of the
    /// pointer and of the keyboard.
    stays: bool,
    /// Its window is in view; true for the terminal.
    shown: bool,
}

const TAB_VIEWS: usize = (WINDOW_TABS + 1) * 2;

/// The tabs of one frame. Without `moving` they are those of `snap`; while
/// the tabs change, each one that stays slides from where it stood, a new
/// one comes in and one that is gone goes out where it was.
fn tab_views<'a>(
    layout: &ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
    moving: Option<(&'a ShellSnapshotV1, f32)>,
) -> [Option<TabView<'a>>; TAB_VIEWS] {
    let mut out = [None; TAB_VIEWS];
    let mut n = 0;
    let shown = |snap: &ShellSnapshotV1, tab: Option<u16>| {
        tab.is_none_or(|id| {
            windows(snap)
                .iter()
                .any(|window| window.id == id && window.visible)
        })
    };
    for (tab, r, label) in tabs(layout, snap) {
        let (r, presence) = match moving {
            None => (r, 1.0),
            Some((prev, e)) => match tabs(layout, prev).find(|(other, ..)| *other == tab) {
                Some((_, was, _)) => (
                    ShellRect {
                        x: dots::lerp(was.x as f32, r.x as f32, e) as i32,
                        ..r
                    },
                    1.0,
                ),
                None => (r, e),
            },
        };
        out[n] = Some(TabView {
            tab,
            r,
            label,
            presence,
            stays: true,
            shown: shown(snap, tab),
        });
        n += 1;
    }
    if let Some((prev, e)) = moving {
        for (tab, r, label) in tabs(layout, prev) {
            if n < TAB_VIEWS && !tabs(layout, snap).any(|(other, ..)| other == tab) {
                out[n] = Some(TabView {
                    tab,
                    r,
                    label,
                    presence: 1.0 - e,
                    stays: false,
                    shown: shown(prev, tab),
                });
                n += 1;
            }
        }
    }
    out
}

/// The plus: five of the bar's dots.
fn draw_plus(surface: &mut Surface<'_>, r: ShellRect, touch: Touch) {
    if r.is_empty() {
        return;
    }
    let th = surface.th;
    if touch != Touch::Rest {
        let pad = ShellRect {
            x: r.x + 1,
            y: r.y + 1,
            w: r.w - 2,
            h: r.h - 2,
        };
        paint::fill_round_rect(surface, pad, 7, th.line, touch.wash());
    }
    let (ink, alpha, radius) = match touch {
        Touch::Rest => (th.ink_soft, 0.75, 1.1),
        Touch::Hover => (th.ink, 1.0, 1.3),
        Touch::Pressed => (th.warm(), 1.0, 1.5),
    };
    let (cx, cy) = ((r.x + r.w / 2) as f32 + 0.5, (r.y + r.h / 2) as f32 + 0.5);
    for (dx, dy) in [(0.0, 0.0), (-4.0, 0.0), (4.0, 0.0), (0.0, -4.0), (0.0, 4.0)] {
        dots::dot(surface, cx + dx, cy + dy, radius, ink, alpha);
    }
}

pub(super) fn draw_tabs(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    motion: panels::Motion<'_>,
) {
    let th = surface.th;
    let clip = tabs_region(layout);
    // The tab of whatever has the keyboard is the lit one. While that
    // changes, `t` runs from the earlier snapshot (0) to this one (1).
    let lit = chosen(snap);
    let (was_lit, t) = motion
        .raw()
        .map_or((lit, 1.0), |(prev, t)| (chosen(prev), t));
    let views = tab_views(layout, snap, motion.moving());
    // What is carried, the tab it is over, and where each stands in the row.
    let carried = carried_tab(snap);
    let landing = match snap.ui.hover {
        ShellHitV1::Tab(Some(over)) | ShellHitV1::TabClose(over)
            if carried.is_some() && carried != Some(over) =>
        {
            Some(over)
        }
        _ => None,
    };
    let order_of = |tab: Option<u16>| tabs(layout, snap).position(|(other, ..)| other == tab);
    let carried_at = carried.and_then(|tab| order_of(Some(tab)));
    for view in views.iter().flatten() {
        let (r, tab) = (view.r, view.tab);
        let touch = if view.stays {
            snap.ui.touch(ShellHitV1::Tab(tab))
        } else {
            Touch::Rest
        };
        let close = match tab {
            Some(id) if view.stays => snap.ui.touch(ShellHitV1::TabClose(id)),
            _ => Touch::Rest,
        };
        let touched = touch != Touch::Rest || close != Touch::Rest;
        // How much of the keyboard's light the title has: it leaves the
        // earlier tab and reaches this one with the light under them.
        let glow = if !view.stays {
            0.0
        } else if lit == was_lit {
            f32::from(u8::from(tab == lit))
        } else if tab == lit {
            dots::in_out(dots::seg(t, 0.12, 0.72))
        } else if tab == was_lit {
            1.0 - dots::in_out(dots::seg(t, 0.0, 0.5))
        } else {
            0.0
        };
        // A tab that is held is lifted off the bar; the tab it is carried
        // over shows on which side it would land.
        let held = view.stays
            && snap.ui.pressed == ShellHitV1::Tab(tab)
            && snap.ui.hover != snap.ui.pressed;
        if held {
            let pad = ShellRect {
                x: r.x + 1,
                y: r.y + 1,
                w: r.w - 2,
                h: r.h - 2,
            };
            paint::fill_round_rect(surface, pad, 7, th.line, 30);
        }
        if view.stays
            && let (Some(over), Some(from)) = (landing, carried_at)
            && tab == Some(over)
            && let Some(at) = order_of(tab)
        {
            let x = if from < at { r.right() + 1 } else { r.x - 3 };
            for k in 0..4 {
                dots::dot(
                    surface,
                    x as f32 + 0.5,
                    (r.y + 5 + k * 5) as f32 + 0.5,
                    1.2,
                    th.warm(),
                    0.95,
                );
            }
        }
        let tone = glow.max(if touched || held { 0.75 } else { 0.0 });
        let fade = |color: Rgb| paint::mix(th.bar, color, view.presence);
        let cy = r.y + r.h / 2 + i32::from(touch == Touch::Pressed);
        // The dot at the left says how the window is doing.
        let state = match (tab, view.shown) {
            (None, _) => th.cool(),
            (Some(_), true) => th.ok,
            (Some(_), false) => th.ink_dim,
        };
        dots::dot(
            surface,
            (r.x + 11) as f32 + 0.5,
            cy as f32 + 0.5,
            2.0,
            state,
            (0.8 + 0.2 * tone) * view.presence,
        );
        let tail = if tab.is_some() { TAB_CLOSE } else { 12 };
        let _ = paint::text(
            surface,
            r.x + TAB_LEAD,
            th.text_top(cy, 12),
            th.text(12, fade(paint::mix(th.ink_soft, th.ink, tone))),
            view.label,
            r.w - TAB_LEAD - tail + 6,
        );
        // The close mark shows while the tab is touched; the title does not
        // move for it.
        if tab.is_some() && touched {
            let mark = close_rect(r);
            let (mx, my) = (
                (mark.x + mark.w / 2) as f32 + 0.5,
                (r.y + r.h / 2) as f32 + 0.5,
            );
            let ink = match close {
                Touch::Rest => th.ink_soft,
                Touch::Hover => th.ink,
                Touch::Pressed => th.warm(),
            };
            window_mark(surface, ShellWindowMarkV1::Close, (mx, my), ink, 255);
        }
        // A touched tab shows faintly where its light would lie.
        if touched && glow < 0.5 {
            dots::pool(
                surface,
                clip,
                dots::Pool::still(light_span(r)),
                LIGHT_Y as f32 + 0.5,
                th.ink,
                th.ink,
                0.3,
            );
        }
    }
    // The plus rides at the end of the row as the row grows and shrinks.
    let mut plus = plus_rect(layout, snap);
    if let Some((prev, e)) = motion.moving() {
        let was = plus_rect(layout, prev);
        if !was.is_empty() && !plus.is_empty() {
            plus.x = dots::lerp(was.x as f32, plus.x as f32, e) as i32;
        }
    }
    // A tab carried onto the plus goes to the end of the row.
    let plus_touch = if carried.is_some() && snap.ui.hover == ShellHitV1::NewTab {
        Touch::Pressed
    } else {
        snap.ui.touch(ShellHitV1::NewTab)
    };
    draw_plus(surface, plus, plus_touch);
    // The light under the chosen tab: it glides from where it lay.
    let span_in = |list: &[Option<TabView<'_>>], tab: Option<u16>, stays: bool| {
        list.iter()
            .flatten()
            .find(|view| view.tab == tab && view.stays == stays)
            .map(|view| light_span(view.r))
    };
    let to = span_in(&views, lit, true);
    // Where the light came from: the earlier tab, where it stood then.
    let from = motion.raw().and_then(|(prev, _)| {
        tabs(layout, prev)
            .find(|(tab, ..)| *tab == was_lit)
            .map(|(_, r, _)| light_span(r))
    });
    let pool = match (from, to) {
        (Some(from), Some(to)) if from != to => dots::glide(from, to, t),
        (_, Some(to)) => dots::Pool::still(to),
        _ => return,
    };
    dots::pool(
        surface,
        clip,
        pool,
        LIGHT_Y as f32 + 0.5,
        th.warm(),
        th.hot(),
        1.0,
    );
}

// ---- views --------------------------------------------------------------------

/// Columns of the windows view and the rectangle of one of its cards.
fn window_card(layout: &ShellLayoutV1, at: usize) -> ShellRect {
    let inner_w = layout.main.w - VIEW_PAD * 2;
    let columns = (inner_w / 260).clamp(1, 4);
    let w = (inner_w - CARD_GAP * (columns - 1)) / columns;
    let (col, row) = (at as i32 % columns, at as i32 / columns);
    ShellRect {
        x: layout.main.x + VIEW_PAD + col * (w + CARD_GAP),
        y: layout.main.y + 64 + row * (CARD_H + CARD_GAP),
        w,
        h: CARD_H,
    }
}

/// The cards of the windows view that fit in the work area: the terminal
/// (`None`) first, as in the row of tabs, then the windows.
fn window_cards<'a>(
    layout: &'a ShellLayoutV1,
    snap: &'a ShellSnapshotV1,
) -> impl Iterator<Item = (ShellRect, Option<&'a ShellWindowV1>)> + 'a {
    core::iter::once(None)
        .chain(windows(snap).iter().map(Some))
        .enumerate()
        .map(move |(at, card)| (window_card(layout, at), card))
        .take_while(move |(r, _)| r.bottom() <= layout.main.bottom() - VIEW_PAD)
}

/// What the view in the work area shows of the pointer.
pub(super) fn view_state(snap: &ShellSnapshotV1) -> (ShellHitV1, ShellHitV1) {
    let own = |hit: ShellHitV1| match hit {
        ShellHitV1::WindowCard(_) | ShellHitV1::Spatial(_) => hit,
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellHitV1::Reader(_) => hit,
        _ if super::settings::is_own(hit)
            || super::updates::is_own(hit)
            || super::parts::is_own(hit) =>
        {
            hit
        }
        _ => ShellHitV1::None,
    };
    (own(snap.ui.hover), own(snap.ui.pressed))
}

pub(super) fn view_title(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    title: &str,
    note: &str,
) {
    let th = surface.th;
    let cy = layout.main.y + 34;
    let w = paint::text(
        surface,
        layout.main.x + VIEW_PAD,
        th.text_top(cy, 18),
        th.text(18, th.ink).semibold(),
        title,
        layout.main.w / 2,
    );
    let _ = paint::text(
        surface,
        layout.main.x + VIEW_PAD + w + 14,
        th.text_top(cy + 1, 12),
        th.text(12, th.ink_faint),
        note,
        layout.main.w / 2,
    );
}

fn draw_windows_view(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let open = windows(snap);
    let note = if !snap.live {
        format::plain("--")
    } else {
        format::text(format_args!("{} 個の窓", open_count(snap)))
    };
    view_title(surface, layout, "窓", note.as_str());
    let mut below = layout.main.y + 84;
    for (r, card) in window_cards(layout, snap) {
        // What the card names, whether it has the keyboard, how it is
        // there otherwise, and what to call it by.
        let (id, title, focused, state) = match card {
            None => (
                None,
                super::SHELL_TERMINAL_TITLE,
                terminal_has_keyboard(snap),
                "shell",
            ),
            Some(window) => (
                Some(window.id),
                window.title,
                window.focused,
                if !window.visible {
                    "hidden"
                } else if window.external {
                    "app"
                } else {
                    "shell"
                },
            ),
        };
        let touch = snap.ui.touch(ShellHitV1::WindowCard(id));
        paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
        if touch != Touch::Rest {
            paint::fill_round_rect(surface, r, th.radius(), th.line, touch.wash());
        }
        let (edge, alpha) = if focused {
            (live, 150)
        } else {
            (th.line, th.line_alpha.max(28))
        };
        paint::stroke_round_rect(surface, r, th.radius(), edge, alpha);
        let _ = paint::text(
            surface,
            r.x + 16,
            th.text_top(r.y + 30, 14),
            th.text(14, th.ink),
            title,
            r.w - 32,
        );
        let _ = paint::text(
            surface,
            r.x + 16,
            th.text_top(r.y + 60, 12),
            th.text(12, if focused { live } else { th.ink_faint }),
            if focused {
                panels::say("focused")
            } else {
                panels::say(state)
            },
            r.w - 100,
        );
        if let Some(id) = id {
            let mut name = ShellText::EMPTY;
            let _ = core::fmt::Write::write_fmt(&mut name, format_args!("窓 {id}"));
            let _ = paint::text_right(
                surface,
                r.right() - 16,
                th.text_top(r.y + 60, 12),
                th.text(12, th.ink_faint),
                name.as_str(),
                90,
            );
        }
        below = below.max(r.bottom() + 28);
    }
    if open.is_empty() {
        let _ = paint::text(
            surface,
            layout.main.x + VIEW_PAD,
            th.text_top(below, 13),
            th.text(13, th.ink_faint),
            "起動したアプリは、ここと上のバーに並びます",
            layout.main.w - VIEW_PAD * 2,
        );
    }
}

/// A card of the system view: its body, its outline and its title.
fn view_part(surface: &mut Surface<'_>, r: ShellRect, title: &str) {
    let th = surface.th;
    paint::fill_round_rect(surface, r, th.radius(), th.card, 255);
    paint::stroke_round_rect(surface, r, th.radius(), th.line, th.line_alpha);
    let _ = paint::text(
        surface,
        r.x + th.card_pad(),
        th.text_top(r.y + PART_HEAD_H / 2, 12),
        th.text(12, th.ink_soft),
        title,
        r.w / 2,
    );
}

/// Where the parts of the system view stand in a work area: the services
/// and the frame side by side (or one under the other where there is no
/// room beside), then the counts, then the boot. A part that does not fit
/// is empty and not drawn.
fn system_parts(main: ShellRect) -> [ShellRect; 4] {
    let inner = ShellRect {
        x: main.x + VIEW_PAD,
        y: main.y + 62,
        w: main.w - VIEW_PAD * 2,
        h: main.h - 62 - VIEW_PAD,
    };
    let services_h = PART_HEAD_H + panels::SERVICE_COUNT as i32 * PART_ROW_H + 10;
    let startup_h = PART_HEAD_H + panels::STARTUP_ROWS as i32 * panels::STARTUP_ROW_H + 8;
    let beside = inner.w >= 620;
    let left_w = if beside {
        (inner.w - CARD_GAP) * 45 / 100
    } else {
        inner.w
    };
    let mut parts = [ShellRect::EMPTY; 4];
    let mut y = inner.y;
    parts[0] = ShellRect {
        x: inner.x,
        y,
        w: left_w,
        h: services_h,
    };
    if beside {
        parts[1] = ShellRect {
            x: inner.x + left_w + CARD_GAP,
            y,
            w: inner.w - left_w - CARD_GAP,
            h: services_h,
        };
        y += services_h + CARD_GAP;
    } else {
        y += services_h + CARD_GAP;
        parts[1] = ShellRect {
            x: inner.x,
            y,
            w: inner.w,
            h: services_h,
        };
        y += services_h + CARD_GAP;
    }
    for (part, h) in [(2, COUNTS_H), (3, startup_h)] {
        parts[part] = ShellRect {
            x: inner.x,
            y,
            w: inner.w,
            h,
        };
        y += h + CARD_GAP;
    }
    parts.map(|part| {
        if part.bottom() <= inner.bottom() {
            part
        } else {
            ShellRect::EMPTY
        }
    })
}

const PART_HEAD_H: i32 = 34;
const PART_ROW_H: i32 = 24;
const COUNTS_H: i32 = 88;

/// A captioned number in a row of `count`: the caption on top, the value
/// and its unit under it.
fn view_value(
    surface: &mut Surface<'_>,
    r: ShellRect,
    y: i32,
    (count, at): (usize, usize),
    (label, value, unit): (&str, &str, &str),
) {
    let th = surface.th;
    let w = (r.w - th.card_pad() * 2) / count as i32;
    let x = r.x + th.card_pad() + at as i32 * w;
    let _ = paint::text(
        surface,
        x,
        th.text_top(y, 12),
        th.text(12, th.ink_faint),
        label,
        w - 8,
    );
    let value_w = paint::text(
        surface,
        x,
        th.text_top(y + 22, 18),
        th.text(18, th.ink).semibold(),
        value,
        w - 8,
    );
    let _ = paint::text(
        surface,
        x + value_w + 5,
        th.text_top(y + 24, 12),
        th.text(12, th.ink_faint),
        unit,
        w - value_w - 10,
    );
}

fn draw_system_view(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let main = layout.main;
    let sum = panels::summary(snap);
    view_title(surface, layout, "システム", sum.message.as_str());
    // The date stands here: the top bar has room for the minute only.
    if snap.wall_clock_s != 0 {
        let local = format::local_seconds(snap.wall_clock_s, layout.utc_offset_min);
        let mut now = format::date(local);
        let _ = core::fmt::Write::write_fmt(
            &mut now,
            format_args!(
                "   {} {}",
                format::clock_hm(local).as_str(),
                format::zone(layout.utc_offset_min).as_str()
            ),
        );
        let _ = paint::text_right(
            surface,
            main.right() - VIEW_PAD,
            th.text_top(main.y + 35, 13),
            th.text(13, th.ink_soft),
            now.as_str(),
            main.w / 3,
        );
    }
    let [services, frame, counts, startup] = system_parts(main);
    if !services.is_empty() {
        view_part(surface, services, "サービス");
        for (at, row) in panels::service_rows(snap).iter().enumerate() {
            let cy = services.y + PART_HEAD_H + at as i32 * PART_ROW_H + PART_ROW_H / 2;
            paint::fill_circle(
                surface,
                (services.x + th.card_pad() + 3) as f32,
                cy as f32,
                3.0,
                row.class.dot(&th, live),
                255,
            );
            let name_w = paint::text(
                surface,
                services.x + th.card_pad() + 16,
                th.text_top(cy, 13),
                th.text(13, th.ink),
                row.name,
                130,
            );
            let _ = paint::text_right(
                surface,
                services.right() - th.card_pad(),
                th.text_top(cy, 12),
                th.text(12, row.class.detail(&th, live)),
                row.detail.as_str(),
                services.w - th.card_pad() * 2 - 16 - name_w - 12,
            );
        }
    }
    if !frame.is_empty() {
        draw_frame_part(surface, frame, snap, live);
    }
    if !counts.is_empty() {
        view_part(surface, counts, "主な数値");
        let [faults, doorbells] = panels::rates(snap);
        let value = |v: u64| {
            if snap.live {
                format::compact(v)
            } else {
                format::plain("--")
            }
        };
        let cells = [
            ("プロセス", value(u64::from(snap.process_count)), ""),
            ("表示", value(u64::from(snap.fps)), "fps"),
            ("ページフォールト", faults, "/s"),
            ("ドアベル", doorbells, "/s"),
            ("自身の権限", value(u64::from(snap.caps_total)), ""),
        ];
        for (at, (label, value, unit)) in cells.iter().enumerate() {
            view_value(
                surface,
                counts,
                counts.y + PART_HEAD_H + 8,
                (cells.len(), at),
                (label, value.as_str(), unit),
            );
        }
    }
    if !startup.is_empty() {
        view_part(surface, startup, "起動時間");
        if let Some(ready) = snap.startup.ready_ms() {
            let mut took = ShellText::EMPTY;
            let _ = core::fmt::Write::write_fmt(
                &mut took,
                format_args!("電源から {}", format::seconds(ready).as_str()),
            );
            let _ = paint::text_right(
                surface,
                startup.right() - th.card_pad(),
                th.text_top(startup.y + PART_HEAD_H / 2, 12),
                th.text(12, th.ink_faint),
                took.as_str(),
                startup.w / 2,
            );
        }
        let now = snap.uptime_ms;
        let span = boot::span_ms(&snap.startup, now);
        let steps = boot::steps(&snap.startup, now, span);
        let table = panels::startup_table(&th, startup);
        for (at, label) in ShellStartupV1::LABELS.iter().enumerate() {
            let time = boot::row_time(&snap.startup, at, steps[at], now);
            boot::row(
                surface,
                &boot::Table {
                    y: startup.y + PART_HEAD_H,
                    ..table
                },
                startup.y + PART_HEAD_H + at as i32 * panels::STARTUP_ROW_H,
                (*label, steps[at], time.as_ref().map(|time| time.as_str())),
                0,
                (0.0, 1.0),
                th.card,
            );
        }
    }
}

/// What a frame costs, over everything the history holds, and how long
/// input took to show in one.
fn draw_frame_part(surface: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1, live: Rgb) {
    let th = surface.th;
    view_part(surface, r, "フレーム");
    let _ = paint::text_right(
        surface,
        r.right() - th.card_pad(),
        th.text_top(r.y + PART_HEAD_H / 2, 11),
        th.text(11, th.attention),
        "入力の目安 4.0 ms",
        r.w / 2,
    );
    let (value, unit) = panels::frame_cost(snap);
    let cy = r.y + PART_HEAD_H + 16;
    let x = r.x + th.card_pad();
    let value_w = paint::text(
        surface,
        x,
        th.text_top(cy, 30),
        th.text(30, th.ink).semibold(),
        value.as_str(),
        160,
    );
    let _ = paint::text(
        surface,
        x + value_w + 7,
        th.text_top(cy + 6, 13),
        th.text(13, th.ink_faint),
        unit,
        40,
    );
    let _ = paint::text_right(
        surface,
        r.right() - th.card_pad(),
        th.text_top(cy + 6, 12),
        th.text(12, th.ink_faint),
        "直前のフレームの描画",
        r.w / 2,
    );
    let history = snap.history(&snap.frame_us_hist);
    let values_y = r.bottom() - 64;
    paint::sparkline(
        surface,
        ShellRect {
            x,
            y: r.y + PART_HEAD_H + 42,
            w: r.w - th.card_pad() * 2,
            h: (values_y - 12 - (r.y + PART_HEAD_H + 42)).max(20),
        },
        history,
        panels::frame_scale(history),
        live,
        // What the dashed line is stands in the head of the part: over the
        // curve it would hide it.
        Some((panels::INPUT_BUDGET_US, th.attention, "")),
        None,
    );
    let [p95, worst, samples] = panels::input_latency(snap);
    let cells = [
        ("入力から描画 p95", p95.0, p95.1),
        ("最悪", worst.0, worst.1),
        ("直近の入力", samples.0, "回"),
    ];
    for (at, (label, value, unit)) in cells.iter().enumerate() {
        let unit = if value.as_str() == "--" { "" } else { unit };
        view_value(
            surface,
            r,
            values_y + 8,
            (cells.len(), at),
            (label, value.as_str(), unit),
        );
    }
}

/// The columns of the process list: what stands over each, and how far from
/// the left edge it begins, in parts of a hundred of the width.
const PROCESS_COLUMNS: [(&str, i32); 6] = [
    ("名前", 0),
    ("PID", 30),
    ("種類", 44),
    ("スレッド", 66),
    ("状態", 79),
    ("CPU", 93),
];

fn draw_processes_view(surface: &mut Surface<'_>, layout: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    let th = surface.th;
    let main = layout.main;
    let (x0, w) = (main.x + VIEW_PAD, main.w - VIEW_PAD * 2);
    let column = |at: usize| x0 + w * PROCESS_COLUMNS[at].1 / 100;
    let width = |at: usize| {
        let end = PROCESS_COLUMNS.get(at + 1).map_or(100, |next| next.1);
        w * (end - PROCESS_COLUMNS[at].1) / 100 - 8
    };
    let note = if snap.live && snap.process_list != 0 {
        format::text(format_args!("システム全体で {}", snap.process_count))
    } else {
        format::plain("--")
    };
    view_title(surface, layout, "プロセス", note.as_str());
    let head_cy = main.y + 72;
    for (at, (label, _)) in PROCESS_COLUMNS.iter().enumerate() {
        let _ = paint::text(
            surface,
            column(at),
            th.text_top(head_cy, 12),
            th.text(12, th.ink_faint),
            label,
            width(at) + 8,
        );
    }
    paint::blend_rect(
        surface,
        ShellRect {
            x: x0,
            y: head_cy + 12,
            w,
            h: 1,
        },
        th.line,
        th.line_alpha.max(24),
    );
    if snap.process_list == 0 {
        let _ = paint::text(
            surface,
            x0,
            th.text_top(head_cy + 28, 13),
            th.text(13, th.ink_faint),
            "プロセスの一覧はまだありません",
            w,
        );
        return;
    }
    let first_cy = head_cy + 28;
    let foot_cy = main.bottom() - VIEW_PAD - 6;
    let fitting = ((foot_cy - 16 - first_cy) / PART_ROW_H + 1).max(0) as usize;
    processes::with_processes(|list| {
        for (line, row) in list.rows().take(fitting).enumerate() {
            let cy = first_cy + line as i32 * PART_ROW_H;
            draw_process(surface, row, cy, &column, &width);
        }
        let unseen = list.len().saturating_sub(fitting) as u32 + list.more();
        let measured = list.rows().any(|row| row.cpu_permille.is_some());
        let mut foot = ShellText::EMPTY;
        if unseen > 0 {
            let _ = core::fmt::Write::write_fmt(&mut foot, format_args!("ほか {unseen} 件　"));
        }
        if !measured {
            let _ = core::fmt::Write::write_str(&mut foot, "CPU の使用率はまだ測っていません");
        }
        let _ = paint::text(
            surface,
            x0,
            th.text_top(foot_cy, 12),
            th.text(12, th.ink_faint),
            foot.as_str(),
            w,
        );
    });
}

fn draw_process(
    surface: &mut Surface<'_>,
    row: &ShellProcessV1,
    cy: i32,
    column: &impl Fn(usize) -> i32,
    width: &impl Fn(usize) -> i32,
) {
    let th = surface.th;
    let name = if row.name.is_empty() {
        "名前は不明"
    } else {
        row.name.as_str()
    };
    let cells = [
        format::plain(name),
        format::text(format_args!("{}", row.pid)),
        format::plain(row.kind.name()),
        format::text(format_args!("{}", row.threads)),
        format::plain(if row.waiting {
            "待機"
        } else {
            "準備完了"
        }),
        match row.cpu_permille {
            Some(share) => format::text(format_args!("{}.{}%", share / 10, share % 10)),
            None => format::plain("\u{2014}"),
        },
    ];
    for (at, cell) in cells.iter().enumerate() {
        let ink = match at {
            0 if row.name.is_empty() => th.ink_faint,
            0 => th.ink,
            4 if !row.waiting => th.ink,
            _ => th.ink_soft,
        };
        let _ = paint::text(
            surface,
            column(at),
            th.text_top(cy, 13),
            th.text(13, ink),
            cell.as_str(),
            width(at) + 6,
        );
    }
}

/// Draws the view that takes the terminal's place; nothing in the terminal
/// view.
pub(super) fn draw_view(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    match layout.view {
        ShellViewV1::Terminal | ShellViewV1::Tile => {}
        ShellViewV1::Windows => draw_windows_view(surface, layout, snap, live),
        ShellViewV1::System => draw_system_view(surface, layout, snap, live),
        ShellViewV1::Processes => draw_processes_view(surface, layout, snap),
        ShellViewV1::Task => super::task::draw(surface, layout, snap),
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellViewV1::Reader => super::reader_view::draw(surface, layout, snap),
        ShellViewV1::Settings => super::settings::draw(surface, layout, snap, live),
        ShellViewV1::Updates => super::updates::draw(surface, layout, snap, live),
        ShellViewV1::Parts => super::parts::draw(surface, layout, snap, live),
        ShellViewV1::City => {
            // The Wasm display consumes this request before the frame. Its
            // full-resolution scene is composited over the retained shell.
            #[cfg(not(target_arch = "wasm32"))]
            super::spatial::draw(surface, layout, snap)
        }
    }
}

// ---- pointer ------------------------------------------------------------------

/// The part of the rail, the tabs or the view at a point; `None` when the
/// point is on none of them.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    if layout.rail.contains(x, y) {
        for (at, view) in rail_views(layout, snap).enumerate() {
            if rail_button(layout, at).contains(x, y) {
                return Some(ShellHitV1::View(view));
            }
        }
        if !layout.is_compact() && rail_customize(layout).contains(x, y) {
            return Some(ShellHitV1::Customize);
        }
        return None;
    }
    if tabs_rect(layout).contains(x, y) {
        if plus_rect(layout, snap).contains(x, y) {
            return Some(ShellHitV1::NewTab);
        }
        return tabs(layout, snap).find(|(_, r, _)| r.contains(x, y)).map(
            |(tab, r, _)| match tab {
                Some(id) if close_rect(r).contains(x, y) => ShellHitV1::TabClose(id),
                _ => ShellHitV1::Tab(tab),
            },
        );
    }
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    if layout.view == ShellViewV1::Reader
        && !snap.ui.edit
        && let Some(hit) = super::reader_view::hit(layout, snap, x, y)
    {
        return Some(hit);
    }
    if layout.view == ShellViewV1::Task
        && let Some(hit) = super::task::hit(layout, snap, x, y)
    {
        return Some(hit);
    }
    if layout.view != ShellViewV1::Terminal && layout.main.contains(x, y) {
        #[cfg(not(target_arch = "wasm32"))]
        if layout.view == ShellViewV1::City
            && let Some(hit) = super::spatial::hit(layout, snap, x, y)
        {
            return Some(hit);
        }
        if layout.view == ShellViewV1::Windows
            && let Some((_, card)) = window_cards(layout, snap).find(|(r, _)| r.contains(x, y))
        {
            return Some(ShellHitV1::WindowCard(card.map(|window| window.id)));
        }
        if layout.view == ShellViewV1::Settings
            && let Some(hit) = super::settings::hit(layout, snap, x, y)
        {
            return Some(hit);
        }
        if layout.view == ShellViewV1::Updates
            && let Some(hit) = super::updates::hit(layout, snap, x, y)
        {
            return Some(hit);
        }
        if layout.view == ShellViewV1::Parts
            && let Some(hit) = super::parts::hit(layout, snap, x, y)
        {
            return Some(hit);
        }
        // The view's own ground: nothing acts, and the terminal that is
        // not shown must not get the press either.
        return Some(ShellHitV1::Sheet);
    }
    None
}
