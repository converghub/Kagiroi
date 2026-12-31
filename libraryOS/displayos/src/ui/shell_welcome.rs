//! The first guide, as it stands on the screen. Its pages, what is chosen on
//! them and how they look are `ui::shell`'s (`ShellWelcomeV1`); this is the
//! part that touches the running system: when the guide comes, what is
//! chosen put into effect and kept, and the sheet on its way.
//!
//! It comes by itself on a desk whose disk holds no settings (`shell_store`
//! says so), once: when it goes, what was chosen is written, and a file is
//! there. Later the search opens it. While it is open it has the keys and
//! every press; only the cards of the notices stay in reach. The dock is
//! down for so long, and comes when there is something to say of it.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::CARRY_WELCOME;
use crate::ui::shell::{
    self, Glass, Image, ShellChangeSourceV1, ShellConfigV1, ShellDeskV1, ShellDockSetV1,
    ShellLayoutV1, ShellLightV1, ShellNoticeKindV1, ShellRect, ShellThemeV1, ShellUiV1,
    ShellViewV1, ShellWelcomeAskV1, ShellWelcomeCardV1, ShellWelcomeDoV1, ShellWelcomeKeyV1,
    ShellWelcomePageV1, ShellWelcomePlanV1, ShellWelcomeV1,
};
use crate::ui::shell_raised::{Raised, eased};
use crate::ui::{shell_feed, shell_menu, shell_overview, shell_palette, shell_store};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering};

/// Dawn window id that hosts the shell.
const SHELL_WINDOW_ID: u16 = 6;
/// How long the home is seen before the guide comes.
const COMES_AFTER_MS: u64 = 900;
/// A choice is put into effect when no other one followed for so long: the
/// sky, the sea and all on them are drawn anew for it, and the ring is at
/// its new place by then.
const SETTLES_MS: u64 = 300;
/// How long it takes from one page to the next; what stood there is gone
/// after `LEAVES_MS`, and what comes begins after `ENTERS_AFTER_MS`.
const TURNS_MS: u64 = 280;
const LEAVES_MS: u64 = 110;
const ENTERS_AFTER_MS: u64 = 60;
/// How far beside its place a page comes from and goes to, in units.
const ASIDE: i32 = 26;
/// At a press beside it the sheet moves from side to side for so long, so
/// far at first, in units.
const SHAKES_MS: u64 = 340;
const SHAKES: f32 = 7.0;

/// What a part of the sheet was drawn from.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    guide: ShellWelcomeV1,
    /// The minute the clocks on it show.
    minute: u64,
    look: (ShellThemeV1, [u8; 3], ShellLightV1),
    desk: Option<ShellDeskV1>,
    offset: i16,
    dock: ShellDockSetV1,
    place: ShellRect,
    /// Pixels to a unit, in hundredths.
    scale: i32,
    hover: Option<ShellWelcomeDoV1>,
    pressed: bool,
}

struct Welcome {
    guide: Option<ShellWelcomeV1>,
    /// What was set when it came: what it changed is told by it.
    before: Option<ShellConfigV1>,
    /// Since when the home is seen and the guide is to come by itself.
    waits: Option<u64>,
    /// When what is chosen is put into effect.
    settles: Option<u64>,
    /// The page without its rings, and with them; the one before while it
    /// leaves; the foot under both.
    base: Image,
    page: Image,
    was: Image,
    foot: Image,
    stage: Image,
    page_plan: ShellWelcomePlanV1,
    foot_plan: ShellWelcomePlanV1,
    page_seen: Option<Seen>,
    foot_seen: Option<Seen>,
    /// The picture on the page, its rings and the foot changed by
    /// themselves at the step before: where they arrive is drawn too.
    drew: bool,
    rang: bool,
    stepped: bool,
    /// Since when a page takes the place of the one before, and which way.
    turned: Option<(u64, i32)>,
    shakes: Option<u64>,
    glass: Option<Glass>,
    raised: Raised,
    /// Where its image goes while it does not shake.
    at: (i32, i32),
    /// The sheet's upper left corner, its width and the height of its page
    /// and of all of it, in pixels.
    place: Option<(i32, i32, i32, i32, i32)>,
    /// What the button went down on, until it comes up.
    held: Option<Option<ShellWelcomeDoV1>>,
    pointer: (i32, i32),
    moves: bool,
}

const EMPTY: Image = Image {
    w: 0,
    h: 0,
    px: alloc::vec::Vec::new(),
};

static WELCOME: Mutex<Welcome> = Mutex::new(Welcome {
    guide: None,
    before: None,
    waits: None,
    settles: None,
    base: EMPTY,
    page: EMPTY,
    was: EMPTY,
    foot: EMPTY,
    stage: EMPTY,
    page_plan: ShellWelcomePlanV1::EMPTY,
    foot_plan: ShellWelcomePlanV1::EMPTY,
    page_seen: None,
    foot_seen: None,
    drew: false,
    rang: false,
    stepped: false,
    turned: None,
    shakes: None,
    glass: None,
    raised: Raised::new(CARRY_WELCOME, 16),
    at: (0, 0),
    place: None,
    held: None,
    pointer: (0, 0),
    moves: false,
});
/// The disk has no settings: the guide is to come by itself.
static FIRST: AtomicBool = AtomicBool::new(false);
/// For the compositor and the other parts, which ask with their own locks
/// held.
static OPEN: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);
static HOLDS_DOCK: AtomicBool = AtomicBool::new(false);

/// Nothing was ever set on this disk (`shell_store`, with its own lock
/// held): the guide comes as soon as the home is seen.
pub fn first_start() {
    FIRST.store(true, Ordering::Relaxed);
}

/// Opens the guide, on what is set now. The caller shows the home.
pub fn open() {
    if !shell::shell_ui().desk || is_open() {
        return;
    }
    FIRST.store(false, Ordering::Relaxed);
    let cfg = shell::shell_config();
    begin(ShellWelcomeV1::new(&cfg, false), cfg);
}

fn begin(guide: ShellWelcomeV1, before: ShellConfigV1) {
    let mut welcome = WELCOME.lock();
    welcome.guide = Some(guide);
    welcome.before = Some(before);
    welcome.waits = None;
    welcome.page_seen = None;
    welcome.foot_seen = None;
    welcome.turned = None;
    welcome.moves = true;
    OPEN.store(true, Ordering::Relaxed);
    HOLDS_DOCK.store(true, Ordering::Relaxed);
    drop(welcome);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("welcome"));
}

/// Whether it is open, with every press and the keys.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// Whether any of it is on the screen.
pub fn anything_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Whether the dock is to stay down.
pub fn holds_dock() -> bool {
    HOLDS_DOCK.load(Ordering::Relaxed)
}

/// A desk that starts for the first time: the clock is set to where the
/// desktop's language is spoken before the home is seen, and the guide comes
/// a moment after.
fn starts(ui: &ShellUiV1, now_ms: u64) {
    if !ui.desk {
        return;
    }
    // Whoever is at work already has the dock, and the guide when they come
    // back to the home.
    let boots = crate::ui::window::shell_boot_active();
    let busy = !boots
        && (ui.view != ShellViewV1::Home
            || ui.palette.is_some()
            || shell_menu::is_open()
            || shell_overview::is_open()
            || crate::ui::compositor::focused_id().is_some_and(|id| id != SHELL_WINDOW_ID));
    HOLDS_DOCK.store(!busy, Ordering::Relaxed);
    let cfg = shell::shell_config();
    let known = WELCOME.lock().before;
    let guide = ShellWelcomeV1::new(&cfg, known.is_none());
    if known.is_none() {
        WELCOME.lock().before = Some(cfg);
        put(&guide, ShellChangeSourceV1::Internal, now_ms);
    }
    let from = {
        let mut welcome = WELCOME.lock();
        if boots || busy {
            welcome.waits = None;
            return;
        }
        *welcome
            .waits
            .get_or_insert(now_ms.saturating_add(COMES_AFTER_MS))
    };
    if now_ms >= from {
        FIRST.store(false, Ordering::Relaxed);
        begin(guide, known.unwrap_or(cfg));
    }
}

/// Puts what is chosen into effect. Nothing of the guide is locked.
fn put(guide: &ShellWelcomeV1, source: ShellChangeSourceV1, now_ms: u64) {
    let cfg = shell::shell_config();
    let next = guide.choices(cfg);
    if next == cfg {
        return;
    }
    let ui = shell::shell_ui();
    if shell::apply_shell_config(next, source, now_ms) {
        shell_palette::settle(ui, shell::shell_ui(), true);
    }
}

/// It goes, and what was chosen on it stays.
fn finish(now_ms: u64) {
    let (guide, before) = {
        let mut welcome = WELCOME.lock();
        welcome.settles = None;
        welcome.held = None;
        welcome.moves = true;
        OPEN.store(false, Ordering::Relaxed);
        HOLDS_DOCK.store(false, Ordering::Relaxed);
        (welcome.guide.take(), welcome.before.take())
    };
    let Some(guide) = guide else {
        return;
    };
    put(&guide, ShellChangeSourceV1::Settings, now_ms);
    let after = shell::shell_config();
    if shell_store::keep_first(&before.unwrap_or(after), &after).is_err() {
        shell_feed::notify(
            ShellNoticeKindV1::Attention,
            "選んだ設定を保存できませんでした",
        );
    }
}

/// What follows from something that was done on it.
fn asked(ask: Option<ShellWelcomeAskV1>, now_ms: u64) {
    match ask {
        Some(ShellWelcomeAskV1::Chosen) => {
            let mut welcome = WELCOME.lock();
            let page = welcome.guide.map(|guide| guide.page());
            // How the keys are read shows with the next one that is pressed,
            // and nothing is drawn anew for it.
            let after = if page == Some(ShellWelcomePageV1::Keys) {
                0
            } else {
                SETTLES_MS
            };
            welcome.settles = Some(now_ms.saturating_add(after));
        }
        Some(ShellWelcomeAskV1::Done | ShellWelcomeAskV1::Skipped) => finish(now_ms),
        None => {}
    }
}

/// The guide at the time of this step. Called once per shell step, after
/// the pointer's buttons were handled.
pub fn tick(now_ms: u64, pointer: (i32, i32)) {
    let first = FIRST.load(Ordering::Relaxed);
    if !first && !is_open() && !anything_shown() {
        return;
    }
    let ui = shell::shell_ui();
    if first {
        starts(&ui, now_ms);
    }
    if is_open() && (!ui.desk || ui.palette.is_some()) {
        // Something else was opened over it, from a notice.
        finish(now_ms);
    }
    let due = {
        let mut welcome = WELCOME.lock();
        let due = welcome.settles.is_some_and(|at| now_ms >= at);
        if due {
            welcome.settles = None;
        }
        welcome.guide.filter(|_| due)
    };
    if let Some(guide) = due {
        put(&guide, ShellChangeSourceV1::Settings, now_ms);
    }
    let cfg = shell::shell_config();
    let layout = crate::ui::window::shell_shown_layout().filter(|layout| layout.desk.is_some());
    let wall_clock_s = shell_feed::snapshot().wall_clock_s;
    let mut welcome = WELCOME.lock();
    welcome.pointer = pointer;
    match layout {
        Some(layout) if welcome.guide.is_some() => {
            welcome.show(&layout, &cfg, wall_clock_s, now_ms);
        }
        _ => welcome.go(now_ms, cfg.motion),
    }
    SHOWN.store(welcome.raised.is_there(), Ordering::Relaxed);
}

impl Welcome {
    /// What lies at a point of the screen on the sheet: on its page, and on
    /// its foot.
    fn part_at(&self, (x, y): (i32, i32)) -> [Option<ShellWelcomeDoV1>; 2] {
        let Some((left, top, w, page, h)) = self.place else {
            return [None; 2];
        };
        let (x, y) = (x - left, y - top);
        if !(0..w).contains(&x) || !(0..h).contains(&y) {
            return [None; 2];
        }
        let scale = shell::shell_scale();
        let x = scale.units(x);
        if y < page {
            [self.page_plan.at(x, scale.units(y)), None]
        } else {
            [None, self.foot_plan.at(x, scale.units(y - page))]
        }
    }

    /// Whether a point of the screen is on the sheet.
    fn covers(&self, (x, y): (i32, i32)) -> bool {
        self.place.is_some_and(|(left, top, w, _, h)| {
            (left..left + w).contains(&x) && (top..top + h).contains(&y)
        })
    }

    /// The sheet at this step.
    fn show(
        &mut self,
        layout: &ShellLayoutV1,
        cfg: &ShellConfigV1,
        wall_clock_s: u64,
        now_ms: u64,
    ) {
        let Some(guide) = self.guide.as_mut() else {
            return;
        };
        guide.tick(now_ms);
        let guide = *guide;
        let scale = shell::shell_scale();
        let place = shell::shell_welcome_place(layout);
        let under = self.part_at(self.pointer);
        let (hover, pressed) = match self.held {
            Some(held) => (
                under.map(|does| does.filter(|does| held == Some(*does))),
                true,
            ),
            None => (under, false),
        };
        let seen = |guide: ShellWelcomeV1, hover| Seen {
            guide,
            minute: wall_clock_s / 60,
            look: (layout.theme, cfg.accent(), cfg.light),
            desk: layout.desk,
            offset: layout.utc_offset_min,
            dock: cfg.dock,
            place,
            scale: scale.px(100),
            hover,
            pressed,
        };
        let card = |hover| ShellWelcomeCardV1 {
            guide: &guide,
            layout,
            cfg,
            wall_clock_s,
            now_ms,
            hover,
            pressed,
        };
        let comes = self.raised.is_new();

        // The page: another one takes its place beside the one that leaves.
        let page_seen = seen(guide.on_page(), hover[0]);
        let before = self.page_seen.map(|seen| seen.guide.page());
        if !comes && before.is_some_and(|before| before != guide.page()) {
            core::mem::swap(&mut self.was, &mut self.page);
            let by = guide.page().at() as i32 - before.map_or(0, |page| page.at() as i32);
            self.turned = Some((now_ms, by.signum()));
        }
        let mut anew = false;
        let draws = guide.draws(now_ms);
        if self.page_seen != Some(page_seen) || draws || self.drew {
            self.page_plan = shell::shell_welcome_page(&card(hover[0]), &mut self.base);
            self.page_seen = Some(page_seen);
            anew = true;
        }
        self.drew = draws;
        let rings = guide.rings(now_ms);
        if anew || rings || self.rang {
            let card = card(hover[0]);
            shell::shell_welcome_rings(&card, &self.page_plan, &self.base, &mut self.page);
            anew = true;
        }
        self.rang = rings;

        // The foot, which stays while the pages change.
        let foot_seen = seen(guide.at_foot(), hover[1]);
        let steps = guide.steps(now_ms);
        if self.foot_seen != Some(foot_seen) || steps || self.stepped {
            self.foot_plan = shell::shell_welcome_foot(&card(hover[1]), &mut self.foot);
            self.foot_seen = Some(foot_seen);
            anew = true;
        }
        self.stepped = steps;

        // What moves by itself: the pages, and the sheet at a press beside it.
        let turning = self
            .turned
            .filter(|(since, _)| cfg.motion && now_ms.saturating_sub(*since) < TURNS_MS);
        if turning.is_none() && self.turned.take().is_some() {
            // Where it arrives is drawn too.
            self.was = EMPTY;
            anew = true;
        }
        if anew || turning.is_some() || comes {
            anew = true;
            self.compose(layout, place, turning, now_ms);
        }
        let shakes = self
            .shakes
            .filter(|since| cfg.motion && now_ms.saturating_sub(*since) < SHAKES_MS);
        self.shakes = shakes;
        let aside = shakes.map_or(0, |since| {
            let t = now_ms.saturating_sub(since) as f32 / SHAKES_MS as f32;
            let far = scale.px(100) as f32 / 100.0 * SHAKES * (1.0 - t) * (1.0 - t);
            let swing = libm::sinf(t * 2.5 * core::f32::consts::TAU);
            libm::roundf(far * swing) as i32
        });
        self.raised.at = (self.at.0 + aside, self.at.1);
        self.raised.come(now_ms);
        self.raised.show(now_ms, cfg.motion, anew);
        self.moves =
            self.raised.moves() || turning.is_some() || shakes.is_some() || draws || rings || steps;

        // The dock comes when the last page tells of it, unless the sheet
        // stands over its place.
        let last = guide.page() == ShellWelcomePageV1::Ready;
        let holds = !last || shell::shell_welcome_over_dock(layout);
        HOLDS_DOCK.store(holds, Ordering::Relaxed);
    }

    /// Draws the sheet as it is at this step.
    fn compose(
        &mut self,
        layout: &ShellLayoutV1,
        place: ShellRect,
        turning: Option<(u64, i32)>,
        now_ms: u64,
    ) {
        let scale = shell::shell_scale();
        let shown = match turning {
            None => [None, Some((&self.page, 0, 256))],
            Some((since, way)) => {
                let aside = (scale.px(ASIDE) * way) as f32;
                let share = |left: f32| libm::roundf(256.0 * left) as u32;
                let out = eased(since, now_ms, LEAVES_MS);
                let enters = since + ENTERS_AFTER_MS;
                let come = if now_ms < enters {
                    0.0
                } else {
                    eased(enters, now_ms, TURNS_MS - ENTERS_AFTER_MS)
                };
                [
                    Some((
                        &self.was,
                        -libm::roundf(aside * out) as i32,
                        share(1.0 - out),
                    )),
                    Some((
                        &self.page,
                        libm::roundf(aside * (1.0 - come)) as i32,
                        share(come),
                    )),
                ]
            }
        };
        let room = shell::shell_welcome_sheet(
            layout,
            &mut self.glass,
            &mut self.stage,
            shown,
            &self.foot,
            &mut self.raised.image,
        );
        let (left, top) = (scale.px(place.x), scale.px(place.y));
        if let Some((side, above)) = room {
            self.at = (left - side, top - above);
        }
        let (w, page) = (self.page.w as i32, self.page.h as i32);
        self.place = Some((left, top, w, page, page + self.foot.h as i32));
    }

    /// It is not wanted: the last of it fades.
    fn go(&mut self, now_ms: u64, motion: bool) {
        if !self.raised.go(now_ms, motion) {
            self.moves = true;
            return;
        }
        self.moves = false;
        self.place = None;
        (self.page_seen, self.foot_seen) = (None, None);
        for image in [
            &mut self.base,
            &mut self.page,
            &mut self.was,
            &mut self.foot,
            &mut self.stage,
        ] {
            *image = EMPTY;
        }
    }
}

/// When it next changes by itself; `None` while nothing on it moves.
pub fn deadline() -> Option<u64> {
    let now = crate::orchestrator::monotonic_ms();
    if FIRST.load(Ordering::Relaxed) && shell::shell_ui().desk {
        // The boot ends by itself. What else it waits for is done by the
        // person, whose keys and presses are steps of their own.
        let looks = if crate::ui::window::shell_boot_active() {
            100
        } else {
            1000
        };
        let waits = WELCOME.lock().waits;
        return Some(waits.unwrap_or(now.saturating_add(looks)).max(1));
    }
    let welcome = WELCOME.lock();
    if welcome.moves {
        return Some(now.saturating_add(16));
    }
    let word = welcome.guide.and_then(|guide| guide.deadline());
    [welcome.settles, word].into_iter().flatten().min()
}

/// The left button is to go down at (`x`, `y`) while the guide is open: true
/// when the press is the guide's. On its last page there is nothing left to
/// choose: a press beside it ends it and goes where it would have gone.
pub fn takes_press(x: i32, y: i32) -> bool {
    let over = {
        let welcome = WELCOME.lock();
        let last = welcome
            .guide
            .is_some_and(|guide| guide.page() == ShellWelcomePageV1::Ready);
        last && !welcome.covers((x, y))
    };
    if over {
        finish(crate::orchestrator::monotonic_ms());
    }
    !over
}

/// The left button went down, or came up, at (`x`, `y`).
pub fn button(x: i32, y: i32, down: bool) {
    let now_ms = crate::orchestrator::monotonic_ms();
    let motion = shell::shell_config().motion;
    let ask = {
        let mut welcome = WELCOME.lock();
        let on = welcome.covers((x, y));
        let [page, foot] = welcome.part_at((x, y));
        let does = page.or(foot);
        welcome.moves = true;
        if down {
            welcome.held = Some(does);
            if !on {
                welcome.shakes = Some(now_ms);
            }
            return;
        }
        let held = welcome.held.take().flatten();
        let Some(does) = held.filter(|held| does == Some(*held)) else {
            return;
        };
        let guide = welcome.guide.as_mut();
        guide.and_then(|guide| guide.act(does, now_ms, motion))
    };
    asked(ask, now_ms);
}

/// The right or the middle button changed. True when it is the guide's,
/// where neither does anything.
pub fn other_button(down: bool) -> bool {
    static HELD: AtomicBool = AtomicBool::new(false);
    if !down {
        return HELD.swap(false, Ordering::Relaxed);
    }
    let open = is_open();
    if open {
        HELD.store(true, Ordering::Relaxed);
    }
    open
}

/// A press went lost: nothing is held any more.
pub fn lost() {
    WELCOME.lock().held = None;
}

/// A key while the guide is open, when every one is its but the one that
/// opens the search: that ends the guide and goes on.
pub fn key(event: &KeyEvent) -> bool {
    use ShellWelcomeKeyV1 as Key;
    if !is_open() {
        return false;
    }
    let key = match event {
        KeyEvent::Char(ch) => Key::Char(*ch),
        KeyEvent::Backspace => Key::Backspace,
        KeyEvent::Left | KeyEvent::WordLeft => Key::Left,
        KeyEvent::Right | KeyEvent::WordRight => Key::Right,
        KeyEvent::Up | KeyEvent::CtrlUp => Key::Up,
        KeyEvent::Down | KeyEvent::CtrlDown => Key::Down,
        KeyEvent::Tab => Key::Tab {
            back: crate::ui::runtime::key_with_shift(),
        },
        KeyEvent::Enter => Key::Enter,
        KeyEvent::Esc => Key::Esc,
        KeyEvent::ImeToggle => Key::Japanese("半/全"),
        KeyEvent::ImeOn => Key::Japanese("かな"),
        KeyEvent::ImeOff => Key::Japanese("英数"),
        KeyEvent::ImeConvert => Key::Japanese("変換"),
        KeyEvent::ImeNonConvert => Key::Japanese("無変換"),
        KeyEvent::CtrlP => {
            finish(crate::orchestrator::monotonic_ms());
            return false;
        }
        _ => return true,
    };
    let now_ms = crate::orchestrator::monotonic_ms();
    let motion = shell::shell_config().motion;
    let ask = {
        let mut welcome = WELCOME.lock();
        welcome.moves = true;
        let guide = welcome.guide.as_mut();
        guide.and_then(|guide| guide.key(key, now_ms, motion))
    };
    asked(ask, now_ms);
    true
}
