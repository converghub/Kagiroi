//! The cards of the bar's signs, as they stand on the screen. Which sign the
//! pointer is on, when a card comes and goes, what it says and how it looks
//! are `ui::shell`'s (`shell_bar_*`); this is the part that touches the
//! running system.
//!
//! One sheet hangs under the bar. From sign to sign it slides along, takes
//! the size of the next card and changes what stands on it on the way, and
//! the light behind the signs goes along. A press on the sheet is the
//! sheet's through its release; the keyboard stays where it is. While
//! nothing on it changes, nothing is drawn.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{self, CARRY_BAR, DESKTOP_WINDOW};
use crate::ui::runtime::{UiInput, record_input};
use crate::ui::shell::{
    self, Image, ShellActionV1, ShellBarAimV1, ShellBarCardV1, ShellBarDoV1, ShellBarPlanV1,
    ShellBarSignV1, ShellBarStepV1, ShellConfigV1, ShellHitV1, ShellInputV1, ShellLayoutV1,
    ShellNoticeV1, ShellNoticesV1, ShellSheetV1, ShellSnapshotV1, ShellThemeV1, ShellUiV1,
    ShellUpdatesPressV1, ShellViewV1,
};
use crate::ui::shell_raised::{Raised, eased};
use crate::ui::{
    client_seat, shell_feed, shell_menu, shell_overview, shell_palette, shell_toast, shell_welcome,
};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering};

/// How long the sheet takes to the next sign, or to another size.
const GOES_OVER_MS: u64 = 200;
/// On the way, what stood on it is gone after so long, and what comes begins
/// a little before that and takes the rest of the way.
const LEAVES_MS: u64 = 90;
const ENTERS_AFTER_MS: u64 = 50;
/// How far beside its place it comes from and goes to, in units.
const ASIDE: i32 = 16;
/// How long the light takes to come, to go, and to the next sign.
const LIGHT_MS: u64 = 130;
/// The wheel turns the calendar by one month in this time, not by more.
const MONTH_MS: u64 = 140;

/// What the open card was drawn from.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    sign: ShellBarSignV1,
    /// The sample it tells of, and what does not wait for one.
    sample: u64,
    input: ShellInputV1,
    notices: ShellNoticesV1,
    updates: u32,
    processes: u32,
    look: (ShellThemeV1, [u8; 3]),
    offset: i16,
    month: i16,
    seen_ms: u64,
    hover: Option<ShellBarDoV1>,
    pressed: bool,
}

/// Where the sheet stands from left to right, and its size, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    x: i32,
    w: i32,
    h: i32,
}

/// The sheet on its way to its place.
#[derive(Clone, Copy, Default)]
struct Way {
    from: Place,
    to: Place,
    since: u64,
    /// Which way it went to another card: -1, 1, or 0 for none.
    turned: i32,
}

impl Way {
    fn at(&self, now_ms: u64, motion: bool) -> Place {
        if !motion || self.from == self.to {
            return self.to;
        }
        let t = eased(self.since, now_ms, GOES_OVER_MS);
        let between = |a: i32, b: i32| a + libm::roundf((b - a) as f32 * t) as i32;
        Place {
            x: between(self.from.x, self.to.x),
            w: between(self.from.w, self.to.w),
            h: between(self.from.h, self.to.h),
        }
    }

    fn is_done(&self, now_ms: u64, motion: bool) -> bool {
        let still = self.from == self.to && self.turned == 0;
        !motion || still || now_ms.saturating_sub(self.since) >= GOES_OVER_MS
    }
}

/// The light behind the signs: its left edge, its width and its strength.
#[derive(Clone, Copy, Default)]
struct Light {
    from: [f32; 3],
    to: [f32; 3],
    since: u64,
}

impl Light {
    fn at(&self, now_ms: u64, motion: bool) -> [f32; 3] {
        if !motion {
            return self.to;
        }
        let t = eased(self.since, now_ms, LIGHT_MS);
        core::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * t)
    }

    /// It is to be behind `seat`, or nowhere.
    fn go(&mut self, seat: Option<(i32, i32)>, now_ms: u64, motion: bool) {
        let now = self.at(now_ms, motion);
        let to = match seat {
            Some((x, w)) => [x as f32, w as f32, 255.0],
            // It goes out where it is meant to be, not half way there.
            None => [self.to[0], self.to[1], 0.0],
        };
        if to == self.to {
            return;
        }
        // One that was out comes where it is wanted.
        let from = if now[2] < 1.0 {
            [to[0], to[1], 0.0]
        } else {
            now
        };
        *self = Self {
            from,
            to,
            since: now_ms,
        };
    }

    fn is_still(&self, now_ms: u64, motion: bool) -> bool {
        !motion || self.from == self.to || now_ms.saturating_sub(self.since) >= LIGHT_MS
    }

    fn shown(&self, now_ms: u64, motion: bool) -> Option<(i16, i16, u8)> {
        let [x, w, share] = self.at(now_ms, motion);
        let whole = |v: f32| libm::roundf(v) as i16;
        (share >= 1.0).then(|| (whole(x), whole(w), share as u8))
    }
}

/// A press that went down on the sheet, until it comes up: what it was on,
/// and the message it was on, which another one may have moved by then.
#[derive(Clone, Copy)]
struct Held {
    does: Option<ShellBarDoV1>,
    notice: Option<ShellNoticeV1>,
}

struct Bar {
    aim: ShellBarAimV1,
    /// The card that stands on the sheet.
    sign: Option<ShellBarSignV1>,
    seen: Option<Seen>,
    plan: ShellBarPlanV1,
    /// What is on it, what was before it, and the one that is drawn next.
    now: Image,
    was: Image,
    next: Image,
    stage: Image,
    glass: Option<shell::Glass>,
    raised: Raised,
    way: Way,
    /// Its upper edge, in pixels.
    top: i32,
    light: Light,
    month: i16,
    turned_ms: u64,
    /// When the messages had been looked at as their card opened.
    seen_ms: u64,
    held: Option<Held>,
    moves: bool,
}

static BAR: Mutex<Bar> = Mutex::new(Bar {
    aim: ShellBarAimV1::REST,
    sign: None,
    seen: None,
    plan: ShellBarPlanV1 {
        w: 0,
        h: 0,
        parts: alloc::vec::Vec::new(),
    },
    now: EMPTY,
    was: EMPTY,
    next: EMPTY,
    stage: EMPTY,
    glass: None,
    raised: Raised::new(CARRY_BAR, -10),
    way: Way {
        from: Place { x: 0, w: 0, h: 0 },
        to: Place { x: 0, w: 0, h: 0 },
        since: 0,
        turned: 0,
    },
    top: 0,
    light: Light {
        from: [0.0; 3],
        to: [0.0; 3],
        since: 0,
    },
    month: 0,
    turned_ms: 0,
    seen_ms: 0,
    held: None,
    moves: false,
});
const EMPTY: Image = Image {
    w: 0,
    h: 0,
    px: alloc::vec::Vec::new(),
};
/// For the compositor, which asks with its windows held.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// A press of the right button that was the bar's, until it comes up.
static RIGHT_HELD: AtomicBool = AtomicBool::new(false);

/// Whether the bar has cards now: the shell is a desk, and neither a sheet
/// nor a menu nor something that fills the screen lies over it.
fn wanted(ui: &ShellUiV1) -> bool {
    ui.desk
        && ui.palette.is_none()
        && !(ui.spatial.cinema && !ui.edit && ui.view == ShellViewV1::City)
        && !crate::ui::window::shell_boot_active()
        && !shell_menu::is_open()
        && !shell_overview::is_open()
        && !shell_welcome::is_open()
        && !compositor::fullscreen_window()
}

/// The sign at (`x`, `y`) of the screen, when the bar is what lies there.
fn sign_at(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    (x, y): (i32, i32),
) -> Option<ShellBarSignV1> {
    let sign = shell::shell_bar_sign_at(layout, snap, x, y)?;
    (compositor::topmost_at(x, y) == Some(DESKTOP_WINDOW)).then_some(sign)
}

/// The bar at the time of this step. Called once per shell step, after the
/// pointer's buttons were handled; `free` is false while something else has
/// the pointer.
pub fn tick(now_ms: u64, pointer: (i32, i32), free: bool) {
    let ui = shell::shell_ui();
    if !ui.desk {
        return;
    }
    shell_palette::say_desk_input();
    // Away from the bar, and nothing of it is on the way.
    let far = pointer.1 >= shell::shell_scale().px(shell::SHELL_TOP_BAR_H);
    if far && ui.palette.is_none() && BAR.lock().rests() {
        return;
    }
    let cfg = shell::shell_config();
    let layout = crate::ui::window::shell_shown_layout().filter(|layout| layout.desk.is_some());
    let mut snap = shell_feed::snapshot();
    snap.ui = ui;
    let open = wanted(&ui);
    // A press on a sign is the shell's until it comes up.
    let free = free || matches!(ui.pressed, ShellHitV1::Sign(_));
    let on = layout
        .as_ref()
        .filter(|_| open && free)
        .and_then(|layout| sign_at(layout, &snap, pointer));
    let mut guard = BAR.lock();
    let bar = &mut *guard;
    let on_sheet = bar.held.is_some() || free && bar.reaches(pointer);
    bar.aim = if open && layout.is_some() {
        // Between the bar and the sheet the pointer is on its way.
        let scale = shell::shell_scale();
        let place = (scale.units(pointer.0), scale.units(pointer.1));
        let sign = on.filter(|_| !bar.covers(pointer));
        bar.aim.at(sign.map(|sign| (sign, place)), on_sheet, now_ms)
    } else {
        bar.aim.closed()
    };
    let showed = match (&layout, bar.aim.open()) {
        (Some(layout), Some(sign)) => bar.show(sign, layout, &snap, &cfg, pointer, now_ms),
        _ => false,
    };
    if !showed {
        if bar.aim.open().is_some() {
            // What it was of is not there any more: an update that is in.
            bar.aim = bar.aim.closed();
        }
        bar.go(now_ms, cfg.motion);
    }
    let lit = bar.aim.open().or(on);
    let seat = layout
        .as_ref()
        .and_then(|layout| shell::shell_bar_wash(layout, &snap, lit?));
    bar.light.go(seat, now_ms, cfg.motion);
    bar.moves = bar.raised.moves()
        || bar.sign.is_some() && !bar.way.is_done(now_ms, cfg.motion)
        || !bar.light.is_still(now_ms, cfg.motion);

    let mut shown = ui.bar;
    shown.open = bar.aim.open();
    shown.wash = bar.light.shown(now_ms, cfg.motion);
    // Looked at, the messages are not new any more.
    let looks = shown.open == Some(ShellBarSignV1::Messages)
        || ui
            .palette
            .is_some_and(|sheet| sheet.sheet() == ShellSheetV1::Messages);
    if looks
        && let Some(newest) = snap.notices.newest()
        && newest.at_ms > shown.looked_ms
    {
        shown.looked_ms = newest.at_ms.max(snap.uptime_ms);
    }
    drop(guard);
    if shown != ui.bar {
        let mut ui = shell::shell_ui();
        ui.bar = shown;
        if shell::set_shell_ui(ui) {
            compositor::refresh_shell_pointer();
        }
    }
}

impl Bar {
    /// Nothing of it is shown, and nothing is about to be.
    fn rests(&self) -> bool {
        self.sign.is_none()
            && !self.moves
            && self.light.to[2] == 0.0
            && self.aim == ShellBarAimV1::REST
    }

    /// Whether a point of the screen is on the sheet.
    fn covers(&self, (x, y): (i32, i32)) -> bool {
        let place = self.way.to;
        self.sign.is_some()
            && (place.x..place.x + place.w).contains(&x)
            && (self.top..self.top + place.h).contains(&y)
    }

    /// `covers`, and the gap between the bar and the sheet with it.
    fn reaches(&self, (x, y): (i32, i32)) -> bool {
        let gap = shell::shell_scale().px(shell::SHELL_TOP_BAR_H);
        self.covers((x, y)) || self.covers((x, self.top)) && (gap..self.top).contains(&y)
    }

    /// What lies at a point of the screen on the sheet.
    fn part_at(&self, (x, y): (i32, i32)) -> Option<ShellBarDoV1> {
        if !self.covers((x, y)) {
            return None;
        }
        let scale = shell::shell_scale();
        self.plan
            .at(scale.units(x - self.way.to.x), scale.units(y - self.top))
    }

    /// The card of `sign` stands on the sheet at this step. False when the
    /// sign is not there.
    fn show(
        &mut self,
        sign: ShellBarSignV1,
        layout: &ShellLayoutV1,
        snap: &ShellSnapshotV1,
        cfg: &ShellConfigV1,
        pointer: (i32, i32),
        now_ms: u64,
    ) -> bool {
        let comes = self.raised.is_new() || self.sign.is_none();
        let other = comes || self.sign != Some(sign);
        if other {
            if shell::shell_bar_wash(layout, snap, sign).is_none() {
                return false;
            }
            self.month = 0;
            self.held = None;
            self.seen_ms = snap.ui.bar.looked_ms;
            if sign == ShellBarSignV1::Work {
                // Which program is how busy is only asked for while somebody
                // looks: from now on.
                shell_feed::request_refresh();
            }
        }
        // What the pointer is on, on a card that has been seen.
        let does = (!other).then(|| self.part_at(pointer)).flatten();
        let (hover, pressed) = match self.held {
            Some(held) => (does.filter(|does| held.does == Some(*does)), true),
            None => (does, false),
        };
        let seen = Seen {
            sign,
            sample: snap.uptime_ms,
            input: snap.input,
            notices: snap.notices,
            updates: snap.updates,
            processes: snap.process_list,
            look: (layout.theme, cfg.accent()),
            offset: layout.utc_offset_min,
            month: self.month,
            seen_ms: self.seen_ms,
            hover,
            pressed,
        };
        let mut anew = false;
        if self.seen != Some(seen) {
            let card = ShellBarCardV1 {
                sign,
                layout,
                snap,
                keyboard: cfg.keyboard,
                accent: cfg.accent(),
                month: self.month,
                seen_ms: self.seen_ms,
                hover,
                pressed,
            };
            self.plan = shell::shell_bar_content(&card, &mut self.next);
            self.seen = Some(seen);
            anew = other
                || (self.next.w, self.next.h) != (self.now.w, self.now.h)
                || self.next.px != self.now.px;
            if anew {
                core::mem::swap(&mut self.now, &mut self.next);
                if other && !comes {
                    // What stood there until now.
                    core::mem::swap(&mut self.was, &mut self.next);
                }
            }
        }
        let Some((x, y)) = shell::shell_bar_place(layout, snap, sign, self.plan.w) else {
            return false;
        };
        let scale = shell::shell_scale();
        self.top = scale.px(y);
        let to = Place {
            x: scale.px(x),
            w: self.now.w as i32,
            h: self.now.h as i32,
        };
        if comes {
            self.way = Way {
                from: to,
                to,
                since: now_ms,
                turned: 0,
            };
        } else if other || to != self.way.to {
            let from = self.way.at(now_ms, cfg.motion);
            self.way = Way {
                from,
                to,
                since: now_ms,
                turned: if other {
                    (2 * to.x + to.w - 2 * from.x - from.w).signum()
                } else {
                    0
                },
            };
        }
        self.sign = Some(sign);
        let moves = !self.way.is_done(now_ms, cfg.motion);
        // The step that arrives is drawn too.
        let arrives = !moves && self.moves;
        if anew || moves || arrives || !self.raised.is_there() {
            anew = true;
            self.compose(layout, now_ms, cfg.motion, moves);
        }
        self.raised.come(now_ms);
        self.raised.show(now_ms, cfg.motion, anew);
        SHOWN.store(true, Ordering::Relaxed);
        true
    }

    /// Draws the sheet as it is at this step.
    fn compose(&mut self, layout: &ShellLayoutV1, now_ms: u64, motion: bool, moves: bool) {
        let place = self.way.at(now_ms, motion);
        let aside = shell::shell_scale().px(ASIDE) * self.way.turned;
        let gone = now_ms.saturating_sub(self.way.since);
        let share = |left: f32| libm::roundf(256.0 * left) as u32;
        let beside = |away: f32| libm::roundf(aside as f32 * away) as i32;
        let shown = if moves && self.way.turned != 0 {
            let out = eased(self.way.since, now_ms, LEAVES_MS);
            let enters = self.way.since + ENTERS_AFTER_MS;
            let come = if gone < ENTERS_AFTER_MS {
                0.0
            } else {
                eased(enters, now_ms, GOES_OVER_MS - ENTERS_AFTER_MS)
            };
            [
                Some((&self.was, -beside(out), share(1.0 - out))),
                Some((&self.now, beside(1.0 - come), share(come))),
            ]
        } else {
            [None, Some((&self.now, 0, 256))]
        };
        let step = ShellBarStepV1 {
            w: place.w.max(1) as usize,
            h: place.h.max(1) as usize,
            shown,
        };
        let at = shell::shell_bar_sheet(
            layout,
            &mut self.glass,
            &mut self.stage,
            &step,
            &mut self.raised.image,
        );
        if let Some((side, above)) = at {
            self.raised.at = (place.x - side, self.top - above);
        }
        if !moves {
            self.was = EMPTY;
        }
    }

    /// No card is wanted: the last of it fades.
    fn go(&mut self, now_ms: u64, motion: bool) {
        self.held = None;
        if self.raised.go(now_ms, motion) {
            if self.sign.take().is_some() {
                self.seen = None;
                (self.now, self.was, self.next, self.stage) = (EMPTY, EMPTY, EMPTY, EMPTY);
                SHOWN.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// When the bar next changes by itself; `None` while nothing on it moves and
/// no card is about to come or to go.
pub fn deadline() -> Option<u64> {
    let bar = BAR.lock();
    if bar.moves {
        return Some(crate::orchestrator::monotonic_ms().saturating_add(16));
    }
    bar.aim.deadline()
}

/// Whether any of a card is on the screen.
pub fn anything_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Where the open card goes to: its left edge, its width and its foot, in
/// pixels.
pub fn open_card() -> Option<(i32, i32, i32)> {
    let bar = BAR.lock();
    let there = bar.aim.open().is_some() && bar.sign.is_some();
    let Place { x, w, h } = bar.way.to;
    there.then_some((x, w, bar.top + h))
}

/// True when (`x`, `y`) is on the open card.
pub fn covers(x: i32, y: i32) -> bool {
    // Asked for from under the window list too: one that is busy is asked
    // again at the next step.
    BAR.try_lock()
        .is_some_and(|bar| bar.aim.open().is_some() && bar.covers((x, y)))
}

/// The card goes, also one that stays.
pub fn close() {
    let mut bar = BAR.lock();
    if bar.aim.open().is_none() {
        return;
    }
    bar.aim = bar.aim.closed();
    bar.held = None;
    bar.moves = true;
}

/// The left button changed at (`x`, `y`). Returns true when the card takes
/// it: a press on it, and everything until its release. A press beside one
/// that stays puts it away and goes where it would have gone.
pub fn button(x: i32, y: i32, down: bool) -> bool {
    let does = {
        let mut bar = BAR.lock();
        if down {
            if bar.aim.open().is_none() {
                return false;
            }
            if !bar.covers((x, y)) {
                let stays = bar.aim.is_pinned();
                drop(bar);
                if stays && !on_a_sign(x, y) {
                    close();
                }
                return false;
            }
            let does = bar.part_at((x, y));
            bar.held = Some(Held {
                does,
                notice: match does {
                    Some(ShellBarDoV1::Notice(at)) => notice(at),
                    _ => None,
                },
            });
            return true;
        }
        let Some(held) = bar.held.take() else {
            return false;
        };
        let does = held.does.filter(|does| bar.part_at((x, y)) == Some(*does));
        does.map(|does| (does, held.notice))
    };
    if let Some((does, notice)) = does {
        carry_out(does, notice);
    }
    true
}

/// Whether a sign lies at (`x`, `y`): its press is the shell's.
fn on_a_sign(x: i32, y: i32) -> bool {
    let mut snap = shell_feed::snapshot();
    snap.ui = shell::shell_ui();
    crate::ui::window::shell_shown_layout()
        .is_some_and(|layout| sign_at(&layout, &snap, (x, y)).is_some())
}

/// The right button changed at (`x`, `y`). True when it is the bar's: on a
/// sign it opens the card to stay, and on a card it does nothing.
pub fn right_button(x: i32, y: i32, down: bool) -> bool {
    if !down {
        return RIGHT_HELD.swap(false, Ordering::Relaxed);
    }
    if !wanted(&shell::shell_ui()) {
        return false;
    }
    let mine = covers(x, y);
    if !mine {
        let mut snap = shell_feed::snapshot();
        snap.ui = shell::shell_ui();
        let sign = crate::ui::window::shell_shown_layout()
            .and_then(|layout| sign_at(&layout, &snap, (x, y)));
        let Some(sign) = sign else {
            close();
            return false;
        };
        let mut bar = BAR.lock();
        bar.aim = bar.aim.pressed(sign);
        bar.moves = true;
    }
    RIGHT_HELD.store(true, Ordering::Relaxed);
    true
}

/// The wheel turned by `lines` over (`x`, `y`). True on an open card: the
/// calendar goes a month on or back, and nothing under a card moves.
pub fn wheel(lines: i32, (x, y): (i32, i32)) -> bool {
    if !covers(x, y) {
        return false;
    }
    let mut bar = BAR.lock();
    let now_ms = crate::orchestrator::monotonic_ms();
    if bar.sign == Some(ShellBarSignV1::Clock) && now_ms.saturating_sub(bar.turned_ms) >= MONTH_MS {
        bar.turned_ms = now_ms;
        bar.month = bar.month.saturating_sub(lines.signum() as i16);
        bar.moves = true;
    }
    true
}

/// A key while a card stays: Esc puts it away. Every other key goes where it
/// always does.
pub fn key(event: &KeyEvent) -> bool {
    if !matches!(event, KeyEvent::Esc) || !BAR.lock().aim.is_pinned() {
        return false;
    }
    close();
    true
}

/// A press on `sign` came up on it, and what it does to the shell is done.
pub fn pressed(sign: ShellBarSignV1) {
    if sign == ShellBarSignV1::Input {
        // The next text is read the other way; the card goes on saying how.
        switch_input(KeyEvent::ImeToggle);
        return;
    }
    let mut bar = BAR.lock();
    bar.aim = if sign.leads() {
        bar.aim.led(sign)
    } else {
        bar.aim.pressed(sign)
    };
    bar.moves = true;
}

/// What the key that switches between letters and Japanese does, wherever
/// the keys go now.
fn switch_input(key: KeyEvent) {
    if client_seat::takes_keys() {
        // A client's text is composed where its keys arrive.
        client_seat::switch(key);
    } else {
        record_input(UiInput::Key(key));
    }
}

fn notice(at: u8) -> Option<ShellNoticeV1> {
    shell_feed::notices()
        .as_slice()
        .get(usize::from(at))
        .copied()
}

/// Does what was pressed on a card. What leads away puts the card away.
fn carry_out(does: ShellBarDoV1, notice: Option<ShellNoticeV1>) {
    use ShellBarDoV1 as Do;
    {
        let mut bar = BAR.lock();
        match does {
            Do::Month(0) => bar.month = 0,
            Do::Month(by) => bar.month = bar.month.saturating_add(i16::from(by)),
            Do::Day(_) | Do::Clear | Do::Kana(_) => {}
            _ => bar.aim = bar.aim.closed(),
        }
        bar.moves = true;
    }
    match does {
        Do::Month(_) | Do::Day(_) => {}
        Do::Settings(section) => shell_palette::show_settings(section),
        // To what arrived, as the sign leads there.
        Do::View(ShellViewV1::Updates) => shell_palette::press_sign(ShellBarSignV1::Updates),
        Do::View(view) => shell_palette::show(view),
        Do::Notice(_) => {
            if let Some(notice) = notice {
                shell_toast::open_notice(&notice);
            }
        }
        Do::Messages => shell_palette::toggle_messages(),
        Do::Clear => {
            shell_feed::clear_notices();
            shell_toast::settled(|_| true);
        }
        Do::Apply(mark) => {
            crate::shell::commands::pkg_live_press(ShellUpdatesPressV1::Apply(mark));
        }
        Do::Kana(true) => switch_input(KeyEvent::ImeOn),
        Do::Kana(false) => switch_input(KeyEvent::ImeOff),
        // Both ask once more, on a sheet of their own.
        Do::Power { restart: true } => shell_palette::act(ShellActionV1::Restart),
        Do::Power { restart: false } => shell_palette::act(ShellActionV1::ShutDown),
    }
}
