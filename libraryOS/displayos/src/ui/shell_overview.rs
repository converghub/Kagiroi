//! The sheet of what is open, as it stands on the screen. How it is laid
//! out and drawn is `ui::shell`'s (`ShellOverviewV1`); this is the part that
//! touches the running system.
//!
//! It is open in one of two ways. Alt+Tab holds it for as long as Alt is
//! down: every Tab goes one on, and what is chosen when Alt is let go gets
//! the keyboard. Nothing is brought to the front on the way, so what was
//! only passed over stays as it was. A person can also open it to stay
//! (F3): then it goes when something is chosen or it is closed, and what it
//! shows follows the windows.

use crate::drivers::keyboard::{self, KeyEvent};
use crate::ui::compositor::{self, CARRY_OVERVIEW, DESKTOP_WINDOW, OpenWindow};
use crate::ui::shell::{
    self, Glass, ShellActionV1, ShellOverviewAtV1, ShellOverviewHitV1, ShellOverviewV1,
    ShellViewV1, ShellViewedV1,
};
use crate::ui::shell_raised::Raised;
use crate::ui::window::presence;
use crate::util::sync::{Mutex, MutexGuard};
use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};

/// How long Alt is held before the sheet comes: a short Alt+Tab goes back
/// to what was used before without it.
const COMES_AFTER_MS: u64 = 110;
/// How often each picture is taken again while it stays.
const LIVE_MS: u64 = 500;
/// How many of what had the keyboard are remembered.
const RECENT: usize = 24;

/// How the sheet is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// It is not, or it is on its way off.
    Shut,
    /// While the press of Alt it came with lasts (`keyboard::alt_press`).
    Lap { press: u32 },
    /// Until something is chosen.
    Stays,
}

struct Overview {
    raised: Raised,
    glass: Option<Glass>,
    layout: Option<ShellOverviewV1>,
    way: Way,
    /// What it lists: the windows, and `None` for `page`.
    listed: Vec<Option<u16>>,
    page: Option<ShellViewV1>,
    /// What it shows of them; nothing before it is to be seen.
    viewed: Vec<ShellViewedV1>,
    at: ShellOverviewAtV1,
    /// When it comes.
    from: u64,
    /// When the next of the pictures is taken again, and which one was last.
    again: u64,
    turn: usize,
    /// Where the pointer was when it last chose: one that rests leaves the
    /// choice to the keys.
    pointer: Option<(i32, i32)>,
    /// What the button went down on.
    pressed: Option<ShellOverviewHitV1>,
    /// Something of it is another than what the image shows.
    stale: bool,
}

static OVERVIEW: Mutex<Overview> = Mutex::new(Overview {
    raised: Raised::new(CARRY_OVERVIEW, 10),
    glass: None,
    layout: None,
    way: Way::Shut,
    listed: Vec::new(),
    page: None,
    viewed: Vec::new(),
    at: ShellOverviewAtV1 {
        chosen: 0,
        hover: None,
        held: false,
    },
    from: 0,
    again: 0,
    turn: 0,
    pointer: None,
    pressed: None,
    stale: false,
});
/// For the compositor and the keyboard, which ask with other locks held.
static SHOWN: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicBool = AtomicBool::new(false);

/// What had the keyboard until now.
struct Used {
    /// The latest first; `None` stands for the page.
    recent: Vec<Option<u16>>,
    /// The page there is to go back to: the one the work area shows, or on
    /// a desk the one a window was picked from.
    page: Option<ShellViewV1>,
}

static USED: Mutex<Used> = Mutex::new(Used {
    recent: Vec::new(),
    page: None,
});

/// The page the work area shows. On a desk the home is none, nor is a window
/// that fills the work area.
fn page_shown() -> Option<ShellViewV1> {
    let ui = shell::shell_ui();
    match (ui.desk, ui.view) {
        (true, ShellViewV1::Home | ShellViewV1::Tile) => None,
        (false, ShellViewV1::Tile) => Some(ShellViewV1::Terminal),
        (_, view) => Some(view),
    }
}

/// Notes what has the keyboard now. False when nothing has it: at home, with
/// no window in front.
fn note() -> bool {
    let page = page_shown();
    let window = compositor::window_in_use();
    let mut used = USED.lock();
    match (page, window) {
        (Some(_), _) => used.page = page,
        // The home was gone to by hand: the page is left.
        (None, None) => used.page = None,
        // A window was picked from the page, which can be gone back to.
        (None, Some(_)) => {}
    }
    if page.is_none() && window.is_none() {
        return false;
    }
    if used.recent.first() != Some(&window) {
        used.recent.retain(|was| *was != window);
        used.recent.insert(0, window);
        used.recent.truncate(RECENT);
    }
    true
}

/// What is open, what was used last in front, and the page among it.
fn listed() -> (Vec<Option<u16>>, Option<ShellViewV1>) {
    let open = compositor::open_windows();
    let used = USED.lock();
    let page = used.page.map(|_| (None, false));
    let mut all: Vec<(Option<u16>, bool)> = page
        .into_iter()
        .chain(open.iter().map(|own| (Some(own.id), own.minimized)))
        .collect();
    all.sort_by_key(|(id, away)| presence::place_on_lap(*id, *away, &used.recent));
    (all.into_iter().map(|(id, _)| id).collect(), used.page)
}

/// The part of the screen between the bars and the dock, in the shell's
/// units.
fn area() -> Option<shell::ShellRect> {
    let scale = shell::shell_scale();
    let area = crate::ui::window::shell_shown_layout()?.area;
    Some(shell::ShellRect {
        x: scale.units(area.x),
        y: scale.units(area.y),
        w: scale.units(area.w),
        h: scale.units(area.h),
    })
}

/// What the sheet shows of `id` among the open windows; `None` stands for
/// `page`.
fn viewed(
    id: Option<u16>,
    page: Option<ShellViewV1>,
    open: &[OpenWindow],
    most: (usize, usize),
) -> Option<ShellViewedV1> {
    use crate::ui::shell_dock::{face_of_page, face_of_window};
    let Some(id) = id else {
        let view = page?;
        return Some(ShellViewedV1 {
            window: None,
            title: shell::shell_view_title(view),
            away: false,
            sign: face_of_page(view),
            picture: None,
        });
    };
    let window = open.iter().find(|window| window.id == id)?;
    Some(ShellViewedV1 {
        window: Some(id),
        title: window.title,
        away: window.minimized,
        sign: face_of_window(id),
        picture: compositor::window_miniature(id, most).map(Arc::new),
    })
}

impl Overview {
    /// Lists these, `chosen` of them marked. The pictures are taken when it
    /// is to be seen.
    fn list(&mut self, listed: Vec<Option<u16>>, page: Option<ShellViewV1>, chosen: usize) {
        self.at.chosen = chosen.min(listed.len().saturating_sub(1));
        self.at.hover = None;
        self.at.held = false;
        (self.listed, self.page) = (listed, page);
        self.viewed = Vec::new();
        self.layout = None;
        self.pressed = None;
        self.stale = true;
    }

    /// Lays it out, and looks at everything it lists.
    fn look(&mut self) {
        let Some(area) = area() else {
            return;
        };
        // One that closed meanwhile has no place on it.
        let open = compositor::open_windows();
        let there = |id: &Option<u16>| id.is_none_or(|id| open.iter().any(|own| own.id == id));
        let chosen = self.listed.get(self.at.chosen).copied();
        self.listed.retain(there);
        if let Some(at) = self.listed.iter().position(|id| Some(*id) == chosen) {
            self.at.chosen = at;
        }
        self.at.chosen = self.at.chosen.min(self.listed.len().saturating_sub(1));
        let layout = ShellOverviewV1::of(self.listed.len(), area, self.way == Way::Stays);
        let (page, most) = (self.page, layout.picture());
        let shows = |id: &Option<u16>| viewed(*id, page, &open, most);
        self.viewed = self.listed.iter().filter_map(shows).collect();
        self.layout = Some(layout);
        self.stale = true;
    }

    /// Follows what is open, and takes one of the pictures again.
    fn follow(&mut self, now_ms: u64) {
        let (now, page) = listed();
        let shown = &self.listed;
        self.again = now_ms.saturating_add((LIVE_MS / shown.len().max(1) as u64).max(60));
        if now.len() != shown.len() || now.iter().any(|id| !shown.contains(id)) {
            // What is still there keeps its place; what is new comes last.
            let chosen = shown.get(self.at.chosen).copied();
            let kept = shown.iter().filter(|id| now.contains(id));
            let new = now.iter().filter(|id| !shown.contains(id));
            let all: Vec<Option<u16>> = kept.chain(new).copied().collect();
            let at = all.iter().position(|id| Some(*id) == chosen);
            self.list(all, page, at.unwrap_or(self.at.chosen));
            self.look();
            return;
        }
        let Some(layout) = self.layout else {
            return;
        };
        self.turn = (self.turn + 1) % shown.len().max(1);
        let page = self.page;
        let Some(one) = self.viewed.get_mut(self.turn) else {
            return;
        };
        let open = compositor::open_windows();
        if let Some(fresh) = viewed(one.window, page, &open, layout.picture())
            && fresh != *one
        {
            *one = fresh;
            self.stale = true;
        }
    }

    /// Whether Alt is still down as it was when the lap began. True for a
    /// sheet that stays, which no key holds.
    fn is_held(&self) -> bool {
        match self.way {
            Way::Lap { press } => keyboard::alt_press() == (press, true),
            _ => true,
        }
    }

    fn close(&mut self) {
        self.way = Way::Shut;
        self.pressed = None;
        OPEN.store(false, Ordering::Relaxed);
    }

    fn open(&mut self, way: Way, from: u64) {
        (self.way, self.from) = (way, from);
        self.pointer = None;
        OPEN.store(true, Ordering::Relaxed);
    }

    /// The choice goes `by` along, or `down` rows down.
    fn step(&mut self, by: i32, down: i32) {
        self.at.chosen = match self.layout {
            Some(layout) => layout.stepped(self.at.chosen, by, down),
            // Not laid out yet, it is one row.
            None => {
                let count = self.listed.len().max(1) as i32;
                (self.at.chosen as i32 + by).rem_euclid(count) as usize
            }
        };
        self.at.hover = None;
        self.stale = true;
    }

    /// What lies at a place of the screen, in pixels.
    fn hit(&self, x: i32, y: i32) -> Option<ShellOverviewHitV1> {
        if !self.raised.is_there() {
            return None;
        }
        let scale = shell::shell_scale();
        self.layout.as_ref()?.hit(scale.units(x), scale.units(y))
    }
}

/// Alt+Tab, or with Shift the other way round: one on while Alt is held,
/// and a new lap when it is another press of Alt.
pub fn lap(back: bool) {
    let by = if back { -1 } else { 1 };
    let now = crate::orchestrator::monotonic_ms();
    let mut overview = OVERVIEW.lock();
    if overview.way != Way::Shut {
        let (press, _) = keyboard::alt_press();
        if !matches!(overview.way, Way::Lap { press: own } if own != press) {
            overview.step(by, 0);
            // A second Tab looks for something: it need not wait.
            overview.from = overview.from.min(now);
            return;
        }
        // The press before is over: what it chose counts first.
        choose(overview);
    } else {
        drop(overview);
    }
    let in_use = note();
    let (all, page) = listed();
    let count = all.len();
    if count == 0 {
        return;
    }
    // From what is in use to the one used before it, or to the last.
    let first = match (in_use, back) {
        (true, false) => 1 % count,
        (false, false) => 0,
        (_, true) => count - 1,
    };
    let (press, held) = keyboard::alt_press();
    let mut overview = OVERVIEW.lock();
    overview.list(all, page, first);
    overview.open(Way::Lap { press }, now.saturating_add(COMES_AFTER_MS));
    if !held {
        choose(overview);
    }
}

/// Goes to what was used before what is used now, without the sheet.
pub fn go_back() {
    let in_use = note();
    let (all, page) = listed();
    if let Some(one) = all.get(usize::from(in_use)).or(all.first()) {
        go_to(*one, page);
    }
}

/// Opens the sheet to stay, or closes it when it is open.
pub fn toggle() {
    if is_open() {
        close();
        return;
    }
    let now = crate::orchestrator::monotonic_ms();
    let _ = note();
    let (all, page) = listed();
    let mut overview = OVERVIEW.lock();
    overview.list(all, page, 0);
    overview.open(Way::Stays, now);
    overview.again = now.saturating_add(LIVE_MS);
    drop(overview);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("overview"));
}

/// Puts it away; nothing is chosen.
pub fn close() {
    OVERVIEW.lock().close();
}

/// The sheet at the time of this step. Called once per shell step.
pub fn tick(now_ms: u64) {
    let _ = note();
    let mut overview = OVERVIEW.lock();
    if !overview.is_held() {
        choose(overview);
        overview = OVERVIEW.lock();
    }
    let overview = &mut *overview;
    let cfg = shell::shell_config();
    if overview.way == Way::Stays && crate::ui::shell_palette::is_open() {
        overview.close();
    }
    if overview.way == Way::Shut || now_ms < overview.from {
        if overview.raised.is_there() && overview.raised.go(now_ms, cfg.motion) {
            overview.viewed = Vec::new();
            overview.layout = None;
        }
        SHOWN.store(overview.raised.is_there(), Ordering::Relaxed);
        return;
    }
    if overview.layout.is_none() {
        overview.look();
    } else if overview.way == Way::Stays && now_ms >= overview.again {
        overview.follow(now_ms);
    }
    let anew = overview.stale || overview.raised.is_new();
    if anew && let Some(layout) = overview.layout {
        let at = shell::shell_overview_image(
            shell::shell_look(),
            cfg.accent(),
            &layout,
            &overview.viewed,
            overview.at,
            &mut overview.glass,
            &mut overview.raised.image,
        );
        let Some(at) = at else {
            return;
        };
        overview.raised.at = at;
        overview.stale = false;
    }
    overview.raised.come(now_ms);
    overview.raised.show(now_ms, cfg.motion, anew);
    SHOWN.store(true, Ordering::Relaxed);
}

/// When it next changes by itself; `None` while it is not there.
pub fn deadline() -> Option<u64> {
    let overview = OVERVIEW.lock();
    let now = crate::orchestrator::monotonic_ms();
    let there = overview.raised.is_there();
    match overview.way {
        _ if overview.raised.moves() => Some(now.saturating_add(16)),
        Way::Shut => there.then(|| now.saturating_add(16)),
        // Alt may be let go at any time.
        Way::Lap { .. } => Some(now.saturating_add(16)),
        Way::Stays if overview.stale || !there => Some(now.saturating_add(16)),
        Way::Stays => Some(overview.again.max(1)),
    }
}

/// Whether any of it is on the screen.
pub fn anything_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Whether it is open, with every press and the keys.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// True when (`x`, `y`) is on the sheet while it is open.
pub fn covers(x: i32, y: i32) -> bool {
    is_open() && OVERVIEW.lock().hit(x, y).is_some()
}

/// The right or the middle button changed. True when it is the sheet's: it
/// closes, as by a press beside it.
pub fn other_button(down: bool) -> bool {
    static HELD: AtomicBool = AtomicBool::new(false);
    if !down {
        return HELD.swap(false, Ordering::Relaxed);
    }
    let open = is_open();
    if open {
        HELD.store(true, Ordering::Relaxed);
        close();
    }
    open
}

/// The pointer is at (`x`, `y`).
pub fn hover(x: i32, y: i32) {
    if !is_open() {
        return;
    }
    let mut overview = OVERVIEW.lock();
    if overview.pointer == Some((x, y)) {
        return;
    }
    // One that rested when the sheet opened under it is at nothing yet.
    if overview.pointer.replace((x, y)).is_none() {
        return;
    }
    let hit = overview.hit(x, y);
    let mut at = ShellOverviewAtV1 {
        hover: hit,
        ..overview.at
    };
    if let Some(ShellOverviewHitV1::One(one) | ShellOverviewHitV1::Close(one)) = hit {
        at.chosen = one;
    }
    if at != overview.at {
        overview.at = at;
        overview.stale = true;
    }
}

/// The left button went down, or came up, at (`x`, `y`) while it is open.
pub fn button(x: i32, y: i32, down: bool) {
    let mut overview = OVERVIEW.lock();
    if overview.way == Way::Shut {
        return;
    }
    let hit = overview.hit(x, y);
    if down {
        overview.pressed = hit;
        overview.at.held = true;
        overview.at.hover = hit;
        overview.stale = true;
        if hit.is_none() {
            overview.close();
        }
        return;
    }
    overview.at.held = false;
    overview.stale = true;
    if overview.pressed.take() != hit {
        return;
    }
    match hit {
        Some(ShellOverviewHitV1::One(at)) => {
            overview.at.chosen = at;
            choose(overview);
        }
        Some(ShellOverviewHitV1::Close(at)) => close_window(overview, at),
        _ => {}
    }
}

/// Closes the window of one it shows. The sheet stays.
fn close_window(mut overview: MutexGuard<'_, Overview>, at: usize) {
    let window = overview.listed.get(at).copied().flatten();
    // It is looked at again as soon as the window may be gone.
    overview.again = crate::orchestrator::monotonic_ms().saturating_add(60);
    drop(overview);
    if let Some(id) = window {
        crate::ui::shell_palette::close_window(id);
    }
}

/// A key while it is open; false when it is none of its.
pub fn key(event: &KeyEvent) -> bool {
    let mut overview = OVERVIEW.lock();
    let lap = match overview.way {
        Way::Shut => return false,
        Way::Lap { .. } => true,
        Way::Stays => false,
    };
    // The other Tabs of a lap, and the first one of the next.
    if lap && matches!(event, KeyEvent::AltTab | KeyEvent::AltShiftTab) {
        return false;
    }
    if !overview.is_held() {
        // Alt went up before this key, which is for what was gone to.
        choose(overview);
        crate::ui::runtime::record_input(crate::ui::runtime::UiInput::Key(*event));
        return true;
    }
    let (by, down) = match event {
        KeyEvent::Left | KeyEvent::WordLeft | KeyEvent::AltShiftTab => (-1, 0),
        KeyEvent::Right | KeyEvent::WordRight | KeyEvent::Tab | KeyEvent::AltTab => (1, 0),
        KeyEvent::Up | KeyEvent::CtrlUp => (0, -1),
        KeyEvent::Down | KeyEvent::CtrlDown => (0, 1),
        KeyEvent::Enter => {
            choose(overview);
            return true;
        }
        KeyEvent::Delete if !lap => {
            let at = overview.at.chosen;
            close_window(overview, at);
            return true;
        }
        KeyEvent::Esc => {
            overview.close();
            return true;
        }
        // With Alt held nothing else is meant.
        _ if lap => return true,
        // Any other key closes it and means what it always does, except the
        // one that opened it.
        other => {
            overview.close();
            return matches!(other, KeyEvent::F3);
        }
    };
    overview.step(by, down);
    true
}

/// Closes the sheet, and goes to what is chosen on it.
fn choose(mut overview: MutexGuard<'_, Overview>) {
    let one = overview.listed.get(overview.at.chosen).copied();
    let (count, page) = (overview.listed.len(), overview.page);
    overview.close();
    drop(overview);
    if let Some(one) = one {
        crate::serial_println!(
            "[GUI] alt_tab visible={} next={}",
            count,
            one.unwrap_or(DESKTOP_WINDOW)
        );
        go_to(one, page);
    }
}

/// Gives a window the keyboard, in front of the others; `None` stands for
/// `page`.
fn go_to(window: Option<u16>, page: Option<ShellViewV1>) {
    use crate::ui::shell_palette;
    let ui = shell::shell_ui();
    match (window, page) {
        (None, Some(view)) if ui.desk => shell_palette::act(ShellActionV1::View(view)),
        (None, _) => shell_palette::pick(DESKTOP_WINDOW),
        (Some(id), _) => {
            if ui.desk && ui.view.fills_work_area() {
                // What stepped aside for the page comes back with its end.
                shell_palette::show(ShellViewV1::Home);
            }
            shell_palette::pick(id);
        }
    }
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("overview"));
}
