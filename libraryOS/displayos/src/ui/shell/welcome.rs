//! The first guide of a desk: three choices and a word on what to do next.
//!
//! Its sheet stands under the big clock and leaves the light in the sky
//! free. What is chosen is put into effect while it is open, so the clock,
//! the sea and the look behind it answer to every choice.
//!
//! This part knows no system: the pages and what stands on them, what a
//! press or a key does (`ShellWelcomeV1`), and where the sheet stands. The
//! running system's part is `ui::shell_welcome`.

use super::alloc::{self, borrow::Cow, vec::Vec};
use super::config::{ShellConfigV1, ShellKeyboardV1, ShellLightV1};
use super::dots;
use super::format::{self, ShellText};
use super::glass::{self, Glass, Look, Stand, Step};
use super::home::{self, ShellDockPlaceV1};
use super::layout::{ShellLayoutV1, ShellRect, TOP_H};
use super::motion;
use super::paint::{self, Rgb, Surface};
use super::pen::{self, TILE_R};
use super::pixels::Image;
use super::pointer::Touch;
use super::scale::to_px;
use super::settings::stage::{self, Scene};
use super::settings::world::{self, PLACES, World};
use super::theme::{ShellThemePresetV1, ShellThemeV1};
use super::widgets::{self, ButtonLevel, Icon};

/// How wide the sheet is, and the room inside its edge.
const W: i32 = 760;
const PAD: i32 = 32;
/// As high as it gets, and as low as everything on it still can be used.
const H: i32 = 500;
const H_LEAST: i32 = 372;
/// The heading of a page, and the row of buttons under every page.
const HEAD_H: i32 = 104;
const HEAD_LEAST: i32 = 78;
const FOOT_H: i32 = 68;
/// What it keeps free to the edges of the screen, the time and the dock.
const AROUND: i32 = 14;
/// How long the light on the map and a ring take to the next choice.
const GLIDE_MS: u64 = 280;
/// How long a word for a place is looked for before the next one begins.
const WORD_MS: u64 = 1_600;

type Pen<'p, 's> = pen::Pen<'p, 's, ShellWelcomeDoV1>;

/// A page of the guide, in the order they come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWelcomePageV1 {
    /// Where the person is: the time follows from it.
    Place,
    Keys,
    Look,
    /// What there is to know to begin.
    Ready,
}

impl ShellWelcomePageV1 {
    pub const ALL: [Self; 4] = [Self::Place, Self::Keys, Self::Look, Self::Ready];

    /// Its place among the pages.
    pub const fn at(self) -> usize {
        self as usize
    }
}

/// What can be done on the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWelcomeDoV1 {
    /// This place of the world, by this city of it.
    Place(u8, u8),
    /// The next place to the east (1) or to the west (-1).
    Step(i8),
    Keyboard(ShellKeyboardV1),
    Look(ShellThemePresetV1),
    Light(ShellLightV1),
    Back,
    Next,
    Skip,
}

/// A key, as far as the guide knows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWelcomeKeyV1 {
    Char(char),
    Backspace,
    /// One that only a Japanese keyboard has, by what is printed on it.
    Japanese(&'static str),
    Left,
    Right,
    Up,
    Down,
    Tab {
        back: bool,
    },
    Enter,
    Esc,
}

/// What follows for the desktop from something that was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWelcomeAskV1 {
    /// Something else is chosen (`ShellWelcomeV1::choices`).
    Chosen,
    /// The person went through all of it.
    Done,
    /// The person wants none of it now.
    Skipped,
}

/// Where a ring is while what it belongs around is not there.
const NOWHERE: f32 = f32::MIN;

/// Something that goes from where it is to where it belongs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Glide {
    from: f32,
    to: f32,
    since: u64,
}

impl Glide {
    const fn at(at: f32) -> Self {
        Self {
            from: at,
            to: at,
            since: 0,
        }
    }

    fn moves(&self, now_ms: u64) -> bool {
        self.from != self.to && now_ms.saturating_sub(self.since) < GLIDE_MS
    }

    /// How much of the way is behind it.
    fn gone(&self, now_ms: u64) -> f32 {
        if self.from == self.to {
            return 1.0;
        }
        motion::ease_out(motion::progress(
            now_ms.saturating_sub(self.since),
            GLIDE_MS,
        ))
    }

    fn now(&self, now_ms: u64) -> f32 {
        dots::lerp(self.from, self.to, self.gone(now_ms))
    }

    fn go(&mut self, to: f32, now_ms: u64, moves: bool) {
        if to == self.to {
            return;
        }
        // What was nowhere is at its place at once.
        self.from = if moves && self.to != NOWHERE {
            self.now(now_ms)
        } else {
            to
        };
        self.to = to;
        self.since = now_ms;
    }
}

/// The guide while it is open: its page and what is chosen on each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellWelcomeV1 {
    page: ShellWelcomePageV1,
    minutes: i16,
    /// The city of that place it was chosen by.
    city: u8,
    keyboard: ShellKeyboardV1,
    preset: ShellThemePresetV1,
    light: ShellLightV1,
    /// The light on the map, in minutes from UTC, the rings around what is
    /// chosen, and the lit one of the dots at the foot.
    band: Glide,
    keys: Glide,
    looks: Glide,
    lights: Glide,
    dot: Glide,
    /// The arrows choose a light, not a look.
    lower: bool,
    /// The button the keyboard is on; else the arrows and Enter are the
    /// page's.
    focus: Option<ShellWelcomeDoV1>,
    /// What is typed to find a place by, when its last letter came, and
    /// whether a place is called like that.
    word: ShellText,
    word_ms: u64,
    found: bool,
    /// The key that was pressed last on the page of the keyboard.
    down: Option<&'static str>,
}

/// The two keyboards as the page has them: the one most people here have
/// comes first.
const KEYBOARDS: [ShellKeyboardV1; 2] = [ShellKeyboardV1::Jis, ShellKeyboardV1::Us];

/// Its place among `all`, as a ring stands on it.
fn seat<T: PartialEq>(all: &[T], one: &T) -> f32 {
    let at = all.iter().position(|own| own == one);
    at.map_or(NOWHERE, |at| at as f32)
}

/// The one `by` places beside the one a ring is on, of so many: the first
/// one while it is on none.
fn beside(ring: &Glide, by: i32, count: usize) -> usize {
    if ring.to == NOWHERE {
        return 0;
    }
    (ring.to as i32 + by).clamp(0, count as i32 - 1) as usize
}

impl ShellWelcomeV1 {
    /// The guide for a desktop set as `cfg`. For the `first` time nobody has
    /// said where this is yet: until they do it is Japan, whose language the
    /// desktop speaks.
    pub fn new(cfg: &ShellConfigV1, first: bool) -> Self {
        const JAPAN: i16 = 540;
        let minutes = if first && cfg.utc_offset_min == 0 {
            JAPAN
        } else {
            cfg.utc_offset_min
        };
        Self {
            page: ShellWelcomePageV1::Place,
            minutes,
            city: 0,
            keyboard: cfg.keyboard,
            preset: cfg.theme.preset,
            light: cfg.light,
            band: Glide::at(f32::from(minutes)),
            keys: Glide::at(seat(&KEYBOARDS, &cfg.keyboard)),
            looks: Glide::at(seat(&ShellThemePresetV1::ALL, &cfg.theme.preset)),
            lights: Glide::at(seat(&ShellLightV1::ALL, &cfg.light)),
            dot: Glide::at(0.0),
            lower: false,
            focus: None,
            word: ShellText::EMPTY,
            word_ms: 0,
            found: true,
            down: None,
        }
    }

    pub fn page(&self) -> ShellWelcomePageV1 {
        self.page
    }

    /// As much of it as its page is drawn from: the same one while only the
    /// foot changes.
    pub fn on_page(&self) -> Self {
        Self {
            focus: None,
            dot: Glide::at(0.0),
            ..*self
        }
    }

    /// As much of it as the foot is drawn from.
    pub fn at_foot(&self) -> Self {
        let rest = Glide::at(0.0);
        Self {
            minutes: 0,
            city: 0,
            keyboard: ShellKeyboardV1::Us,
            preset: ShellThemePresetV1::Midnight,
            light: ShellLightV1::Off,
            band: rest,
            keys: rest,
            looks: rest,
            lights: rest,
            lower: false,
            word: ShellText::EMPTY,
            word_ms: 0,
            found: true,
            down: None,
            ..*self
        }
    }

    /// `cfg` with what is chosen here.
    pub fn choices(&self, cfg: ShellConfigV1) -> ShellConfigV1 {
        let mut next = cfg.with_keyboard(self.keyboard).with_light(self.light);
        next = next.with_utc_offset(self.minutes).unwrap_or(next);
        if next.theme.preset != self.preset {
            next = next.with_theme_kept(self.preset);
        }
        next
    }

    /// Whether the picture on the page changes by itself, so that the page is
    /// drawn again.
    pub fn draws(&self, now_ms: u64) -> bool {
        self.page == ShellWelcomePageV1::Place && self.band.moves(now_ms)
    }

    /// Whether a ring on the page is on its way (`shell_welcome_rings`).
    pub fn rings(&self, now_ms: u64) -> bool {
        match self.page {
            ShellWelcomePageV1::Keys => self.keys.moves(now_ms),
            ShellWelcomePageV1::Look => self.looks.moves(now_ms) || self.lights.moves(now_ms),
            ShellWelcomePageV1::Place | ShellWelcomePageV1::Ready => false,
        }
    }

    /// Whether the foot changes by itself.
    pub fn steps(&self, now_ms: u64) -> bool {
        self.dot.moves(now_ms)
    }

    /// When the word that was typed for a place is over.
    pub fn deadline(&self) -> Option<u64> {
        (!self.word.as_str().is_empty()).then(|| self.word_ms.saturating_add(WORD_MS))
    }

    /// The time has come to `now_ms`: a word that nobody goes on with goes.
    pub fn tick(&mut self, now_ms: u64) {
        if self.deadline().is_some_and(|over| now_ms >= over) {
            self.word = ShellText::EMPTY;
            self.found = true;
        }
    }

    /// Does one of the things that can be done; `moves` is false while
    /// nothing on the desktop moves.
    pub fn act(
        &mut self,
        does: ShellWelcomeDoV1,
        now_ms: u64,
        moves: bool,
    ) -> Option<ShellWelcomeAskV1> {
        self.focus = None;
        let before = (self.minutes, self.keyboard, self.preset, self.light);
        match does {
            ShellWelcomeDoV1::Place(place, city) => {
                self.word = ShellText::EMPTY;
                self.found = true;
                self.go_to(usize::from(place), city, now_ms, moves);
            }
            ShellWelcomeDoV1::Step(by) => {
                self.word = ShellText::EMPTY;
                self.found = true;
                let at = world::nearest(self.minutes) as i32 + i32::from(by);
                self.go_to(
                    at.rem_euclid(PLACES.len() as i32) as usize,
                    0,
                    now_ms,
                    moves,
                );
            }
            ShellWelcomeDoV1::Keyboard(kind) => {
                self.keyboard = kind;
                self.down = None;
                self.keys.go(seat(&KEYBOARDS, &kind), now_ms, moves);
            }
            ShellWelcomeDoV1::Look(preset) => {
                self.preset = preset;
                self.lower = false;
                let to = seat(&ShellThemePresetV1::ALL, &preset);
                self.looks.go(to, now_ms, moves);
            }
            ShellWelcomeDoV1::Light(light) => {
                self.light = light;
                self.lower = true;
                let to = seat(&ShellLightV1::ALL, &light);
                self.lights.go(to, now_ms, moves);
            }
            ShellWelcomeDoV1::Back => self.turn(-1, now_ms, moves),
            ShellWelcomeDoV1::Next if self.page == ShellWelcomePageV1::Ready => {
                return Some(ShellWelcomeAskV1::Done);
            }
            ShellWelcomeDoV1::Next => self.turn(1, now_ms, moves),
            ShellWelcomeDoV1::Skip => return Some(ShellWelcomeAskV1::Skipped),
        }
        let after = (self.minutes, self.keyboard, self.preset, self.light);
        (before != after).then_some(ShellWelcomeAskV1::Chosen)
    }

    fn go_to(&mut self, place: usize, city: u8, now_ms: u64, moves: bool) {
        let Some(place) = PLACES.get(place) else {
            return;
        };
        self.minutes = place.minutes;
        self.city = city;
        self.band.go(f32::from(place.minutes), now_ms, moves);
    }

    fn turn(&mut self, by: i32, now_ms: u64, moves: bool) {
        let at = self.page.at() as i32 + by;
        let Some(page) = usize::try_from(at)
            .ok()
            .and_then(|at| ShellWelcomePageV1::ALL.get(at))
        else {
            return;
        };
        self.page = *page;
        self.lower = false;
        self.down = None;
        self.word = ShellText::EMPTY;
        self.found = true;
        self.dot.go(at as f32, now_ms, moves);
    }

    /// A key while the guide is open.
    pub fn key(
        &mut self,
        key: ShellWelcomeKeyV1,
        now_ms: u64,
        moves: bool,
    ) -> Option<ShellWelcomeAskV1> {
        use ShellWelcomeDoV1 as Do;
        use ShellWelcomeKeyV1 as Key;
        use ShellWelcomePageV1 as Page;
        self.tick(now_ms);
        match (key, self.page) {
            (Key::Esc, _) => return self.act(Do::Skip, now_ms, moves),
            (Key::Enter, _) => {
                let does = self.focus.unwrap_or(Do::Next);
                return self.act(does, now_ms, moves);
            }
            (Key::Char(' '), _) if self.focus.is_some() => {
                let does = self.focus?;
                return self.act(does, now_ms, moves);
            }
            (Key::Tab { back }, _) => {
                self.focus = self.beside_focus(back);
                return None;
            }
            (Key::Char(ch), Page::Place) => return self.typed(ch, now_ms, moves),
            (Key::Backspace, Page::Place) => {
                let word = self.word.as_str();
                let kept = word.char_indices().next_back().map_or(0, |(at, _)| at);
                self.word = format::plain(&self.word.as_str()[..kept]);
                self.word_ms = now_ms;
                self.found = true;
                return None;
            }
            // What is printed on the key says how it is read.
            (Key::Char(ch), Page::Keys) => {
                self.focus = None;
                self.down = stage::key_of(self.keyboard, ch);
                return None;
            }
            (Key::Backspace, Page::Keys) => {
                self.down = Some("Back");
                return None;
            }
            // The key beside the 1 is on both, as another one.
            (Key::Japanese("半/全"), Page::Keys) if self.keyboard == ShellKeyboardV1::Us => {
                return None;
            }
            (Key::Japanese(name), Page::Keys) => {
                // Only one of the two has it.
                let ask = self.act(Do::Keyboard(ShellKeyboardV1::Jis), now_ms, moves);
                self.down = Some(name);
                return ask;
            }
            _ => {}
        }
        let (by, down) = match key {
            Key::Left => (-1, 0),
            Key::Right => (1, 0),
            Key::Up => (0, -1),
            Key::Down => (0, 1),
            _ => return None,
        };
        let does = match self.page {
            Page::Place if by != 0 => Do::Step(by as i8),
            Page::Keys if by != 0 => {
                Do::Keyboard(KEYBOARDS[beside(&self.keys, by, KEYBOARDS.len())])
            }
            Page::Look if down != 0 => {
                self.focus = None;
                self.lower = down > 0;
                return None;
            }
            Page::Look if self.lower => {
                let all = ShellLightV1::ALL;
                Do::Light(all[beside(&self.lights, by, all.len())])
            }
            Page::Look => {
                let all = ShellThemePresetV1::ALL;
                Do::Look(all[beside(&self.looks, by, all.len())])
            }
            Page::Place | Page::Keys | Page::Ready => return None,
        };
        self.act(does, now_ms, moves)
    }

    /// The button beside the one the keyboard is on; between the last and
    /// the first the page itself has it.
    fn beside_focus(&self, back: bool) -> Option<ShellWelcomeDoV1> {
        use ShellWelcomeDoV1::{Back, Next, Skip};
        let there = |does: ShellWelcomeDoV1| match does {
            Back => self.page != ShellWelcomePageV1::Place,
            Skip => self.page != ShellWelcomePageV1::Ready,
            _ => true,
        };
        let all = [None, Some(Next), Some(Back), Some(Skip)];
        let mut at = all.iter().position(|one| *one == self.focus).unwrap_or(0);
        loop {
            at = (at + if back { all.len() - 1 } else { 1 }) % all.len();
            if all[at].is_none_or(there) {
                return all[at];
            }
        }
    }

    /// A letter of the name of a place.
    fn typed(&mut self, ch: char, now_ms: u64, moves: bool) -> Option<ShellWelcomeAskV1> {
        if ch.is_control() || (ch == ' ' && self.word.as_str().is_empty()) {
            return None;
        }
        self.focus = None;
        let small = ch.to_lowercase().next().unwrap_or(ch);
        self.word = format::text(format_args!("{}{small}", self.word.as_str()));
        self.word_ms = now_ms;
        let found = world::found(self.word.as_str());
        self.found = found.is_some();
        let (place, city) = found?;
        let before = self.minutes;
        self.go_to(place, city as u8, now_ms, moves);
        (before != self.minutes).then_some(ShellWelcomeAskV1::Chosen)
    }
}

// ---- where it stands ---------------------------------------------------------------

/// Where a dock below begins that is always there, in units; the lower edge
/// of the screen without one.
fn above_dock(own: &ShellLayoutV1) -> i32 {
    let room = own.desk.map_or(0, |desk| match desk.place {
        ShellDockPlaceV1::Bottom => i32::from(desk.room),
        _ => 0,
    });
    own.h - room
}

/// Whether the sheet stands over the dock's place, on a low screen.
pub fn shell_welcome_over_dock(layout: &ShellLayoutV1) -> bool {
    shell_welcome_place(layout).bottom() > above_dock(&layout.in_units())
}

/// Where the sheet stands on a desk, in units: under the time, its words on
/// the same edge. On a low screen it goes over the dock's place.
pub fn shell_welcome_place(layout: &ShellLayoutV1) -> ShellRect {
    let own = layout.in_units();
    let (left, date) = home::under_time(&own);
    let w = W.min(own.w - AROUND * 2);
    let top = date + AROUND;
    let over_dock = above_dock(&own) - AROUND;
    let foot = if over_dock - top >= H {
        over_dock
    } else {
        own.h - AROUND
    };
    let least = H_LEAST.min(own.h - TOP_H - AROUND * 2);
    let h = (foot - top).clamp(least, H.max(least));
    // With room to spare it stands nearer to the time than to the dock.
    let spare = (foot - top - h).max(0) / 4;
    ShellRect {
        x: (left - PAD).min(own.w - AROUND - w).max(AROUND),
        y: (top + spare).min(foot - h).max(TOP_H + AROUND / 2),
        w,
        h,
    }
}

// ---- the drawing -------------------------------------------------------------------

/// What the sheet is drawn from.
#[derive(Clone, Copy)]
pub struct ShellWelcomeCardV1<'a> {
    pub guide: &'a ShellWelcomeV1,
    pub layout: &'a ShellLayoutV1,
    /// What is in effect.
    pub cfg: &'a ShellConfigV1,
    /// 0 while the time is not known.
    pub wall_clock_s: u64,
    pub now_ms: u64,
    pub hover: Option<ShellWelcomeDoV1>,
    pub pressed: bool,
}

/// How large a part of the sheet is, in units, and what can be pressed on
/// it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShellWelcomePlanV1 {
    pub w: i32,
    pub h: i32,
    pub parts: Vec<(ShellWelcomeDoV1, ShellRect)>,
    /// The map of the world, where every point means a place.
    pub world: Option<ShellRect>,
    /// What a ring goes around on the page: the seats of its first row and
    /// of its second one.
    seats: [Vec<ShellRect>; 2],
}

impl ShellWelcomePlanV1 {
    pub const EMPTY: Self = Self {
        w: 0,
        h: 0,
        parts: Vec::new(),
        world: None,
        seats: [Vec::new(), Vec::new()],
    };

    /// What lies at a point of the part.
    pub fn at(&self, x: i32, y: i32) -> Option<ShellWelcomeDoV1> {
        let part = self.parts.iter().find(|(_, r)| r.contains(x, y));
        part.map(|(does, _)| *does).or_else(|| {
            let (place, city) = world::city_at(self.world?, x, y)?;
            Some(ShellWelcomeDoV1::Place(place as u8, city as u8))
        })
    }
}

/// A page, or the row of buttons under it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Half {
    Page(i32),
    Foot,
}

fn pass(
    card: &ShellWelcomeCardV1<'_>,
    half: Half,
    w: i32,
    surface: Option<&mut Surface<'_>>,
) -> ShellWelcomePlanV1 {
    let th = pen::on_sheet(&card.layout.theme);
    let mut pen = Pen {
        surface,
        th,
        look: Look::of(&th),
        live: card.cfg.accent(),
        w,
        y: 0,
        hover: card.hover,
        pressed: card.pressed,
        parts: Vec::new(),
    };
    let mut on_map = None;
    let mut seats = [Vec::new(), Vec::new()];
    let h = match half {
        Half::Foot => {
            foot(&mut pen, card);
            FOOT_H
        }
        Half::Page(h) => {
            match card.guide.page {
                ShellWelcomePageV1::Place => on_map = Some(place(&mut pen, card, h)),
                ShellWelcomePageV1::Keys => seats[0] = keys(&mut pen, card, h),
                ShellWelcomePageV1::Look => seats = looks(&mut pen, card, h),
                ShellWelcomePageV1::Ready => ready(&mut pen, card, h),
            }
            h
        }
    };
    ShellWelcomePlanV1 {
        w,
        h,
        parts: pen.parts,
        world: on_map,
        seats,
    }
}

fn drawn(
    card: &ShellWelcomeCardV1<'_>,
    half: Half,
    (w, h): (i32, i32),
    out: &mut Image,
) -> ShellWelcomePlanV1 {
    let th = pen::on_sheet(&card.layout.theme);
    let px = |units: i32| to_px(units).max(1) as usize;
    (out.w, out.h) = (px(w), px(h));
    out.px.clear();
    out.px.resize(out.w * out.h, pen::solid(th.card));
    match Surface::sized(&mut out.px, (w, h), (out.w, out.h), th) {
        Some(mut surface) => pass(card, half, w, Some(&mut surface)),
        None => pass(card, half, w, None),
    }
}

/// Draws the page of `card` in `out`, at the scale of the display: all of
/// the sheet over its foot, but for the rings (`shell_welcome_rings`).
pub fn shell_welcome_page(card: &ShellWelcomeCardV1<'_>, out: &mut Image) -> ShellWelcomePlanV1 {
    let r = shell_welcome_place(card.layout);
    let h = r.h - FOOT_H;
    drawn(card, Half::Page(h), (r.w, h), out)
}

/// `page`, which is as `plan` says, in `out`, with the rings around what is
/// chosen where they are at this step. They lie beside everything else, so
/// the page under them stays as it is while they move.
pub fn shell_welcome_rings(
    card: &ShellWelcomeCardV1<'_>,
    plan: &ShellWelcomePlanV1,
    page: &Image,
    out: &mut Image,
) {
    (out.w, out.h) = (page.w, page.h);
    out.px.clear();
    out.px.extend_from_slice(&page.px);
    let th = pen::on_sheet(&card.layout.theme);
    let (live, now_ms, guide) = (card.cfg.accent(), card.now_ms, card.guide);
    let (first, radius) = match guide.page {
        ShellWelcomePageV1::Keys => (&guide.keys, TILE_R),
        ShellWelcomePageV1::Look => (&guide.looks, PICTURE_R),
        ShellWelcomePageV1::Place | ShellWelcomePageV1::Ready => return,
    };
    let px = (out.w, out.h);
    let Some(mut surface) = Surface::sized(&mut out.px, (plan.w, plan.h), px, th) else {
        return;
    };
    for (at, seats) in [(first, &plan.seats[0]), (&guide.lights, &plan.seats[1])] {
        if let Some(r) = on_the_way(at.now(now_ms), seats).filter(|_| at.to != NOWHERE) {
            ring(&mut surface, r, radius, live);
        }
    }
}

/// Draws the foot of the sheet in `out`. It stays while the pages change.
pub fn shell_welcome_foot(card: &ShellWelcomeCardV1<'_>, out: &mut Image) -> ShellWelcomePlanV1 {
    let r = shell_welcome_place(card.layout);
    drawn(card, Half::Foot, (r.w, FOOT_H), out)
}

/// The sheet with the pages of `shown` on it, as `Step` has them, and `foot`
/// under them. Says how far its shadow reaches to the left of it and above
/// it, in pixels.
pub fn shell_welcome_sheet(
    layout: &ShellLayoutV1,
    glass: &mut Option<Glass>,
    stage: &mut Image,
    shown: [Option<(&Image, i32, u32)>; 2],
    foot: &Image,
    out: &mut Image,
) -> Option<(i32, i32)> {
    let look = Look::of(&layout.theme);
    if !glass
        .as_ref()
        .is_some_and(|glass| glass.suits(look, Stand::HIGH))
    {
        *glass = Some(Glass::new(look, Stand::HIGH));
    }
    let glass = glass.as_ref()?;
    let page = shown.iter().flatten().map(|(page, ..)| page.h).max()?;
    let step = Step {
        w: foot.w,
        h: page + foot.h,
        shown,
    };
    glass::staged(look, stage, &step);
    let under = stage.px.get_mut(page * step.w..)?;
    let count = under.len().min(foot.px.len());
    under[..count].copy_from_slice(&foot.px[..count]);
    glass.sheet(step.w, step.h, stage, out);
    let (side, above, _) = glass.room();
    Some((side, above))
}

/// The name of a page `h` high, and a word on what to do there. Says where
/// the rest of the page begins.
fn head(pen: &mut Pen<'_, '_>, h: i32, name: &str, word: &str) -> i32 {
    let (th, room) = (pen.th, pen.w - PAD * 2);
    // On a low screen the page needs the room itself.
    let (name_cy, word_cy, below) = if h < 280 {
        (32, 58, HEAD_LEAST)
    } else {
        (46, 78, HEAD_H)
    };
    pen.words((PAD, name_cy), (24, th.ink, true), name, room);
    pen.words((PAD, word_cy), (13, th.ink_soft, false), word, room);
    below
}

/// The place `at` of the row of `seats`, between two of them where it is
/// not a whole one.
fn on_the_way(at: f32, seats: &[ShellRect]) -> Option<ShellRect> {
    let at = at.clamp(0.0, seats.len().checked_sub(1)? as f32);
    let low = libm::floorf(at) as usize;
    let from = seats.get(low)?;
    let to = seats.get(low + 1).unwrap_or(from);
    let t = at - low as f32;
    let between = |a: i32, b: i32| libm::roundf(dots::lerp(a as f32, b as f32, t)) as i32;
    Some(ShellRect {
        x: between(from.x, to.x),
        y: between(from.y, to.y),
        w: between(from.w, to.w),
        h: between(from.h, to.h),
    })
}

/// The ring around `r`, whose corners are so round.
fn ring(surface: &mut Surface<'_>, r: ShellRect, radius: i32, live: Rgb) {
    paint::stroke_round_band(surface, grown(r, 4), radius + 4, 2, live, 255);
}

fn grown(r: ShellRect, by: i32) -> ShellRect {
    ShellRect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2,
        h: r.h + by * 2,
    }
}

// ---- the place ---------------------------------------------------------------------

/// Returns where the map is.
fn place(pen: &mut Pen<'_, '_>, card: &ShellWelcomeCardV1<'_>, h: i32) -> ShellRect {
    /// The line that says which place it is.
    const LINE_H: i32 = 64;
    let (th, guide) = (pen.th, card.guide);
    let top = head(
        pen,
        h,
        "ようこそ、Kagiroi へ",
        "まず、いまいる場所です。地図を押すか、地名をローマ字で打ってください。",
    );
    word(pen, guide);
    // As wide as its height leaves it.
    let room = (h - top - LINE_H).max(40);
    let mut w = (pen.w - PAD * 2).min(room * 268 / 100);
    while w > 100 && world::height(w) > room {
        w -= 1;
    }
    let map = ShellRect {
        x: (pen.w - w) / 2,
        y: top,
        w,
        h: world::height(w),
    };
    let under = match card.hover {
        Some(ShellWelcomeDoV1::Place(place, city)) => Some((usize::from(place), usize::from(city))),
        _ => None,
    };
    let world = World {
        wall_s: card.wall_clock_s,
        minutes: guide.minutes,
        before: guide.band.from as i16,
        gone: guide.band.gone(card.now_ms),
        under: under.map(|(place, _)| place),
        city: Some(usize::from(guide.city)),
        live: pen.live,
    };
    pen.draw(|surface| world::draw(surface, map, &world));
    if let Some((place, city)) = under {
        tag(pen, card, map, (place, city));
    }

    let cy = h - LINE_H / 2 + 2;
    let mut x = PAD;
    let own = world::of(guide.minutes).map(|at| &PLACES[at]);
    if let Some(own) = own {
        let name = own.city(usize::from(guide.city));
        x += pen.words((x, cy), (20, th.ink, true), name, 260) + 18;
    }
    if card.wall_clock_s != 0 {
        let local = format::local_seconds(card.wall_clock_s, guide.minutes);
        let (time, date) = (format::clock_hm(local), home::date_line(local));
        x += pen.words((x, cy), (20, th.ink, false), time.as_str(), 120) + 18;
        x += pen.words((x, cy + 1), (13, th.ink_soft, false), date.as_str(), 200) + 14;
    }
    let zone = format::text(format_args!(
        "UTC{}",
        format::offset(guide.minutes).as_str()
    ));
    pen.words((x, cy + 1), (12, th.ink_faint, false), zone.as_str(), 110);
    let mut right = pen.w - PAD;
    for (by, sign) in [(1, Icon::After), (-1, Icon::Before)] {
        const ROUND: i32 = 34;
        let r = ShellRect {
            x: right - ROUND,
            y: cy - ROUND / 2,
            w: ROUND,
            h: ROUND,
        };
        let touch = pen.part(ShellWelcomeDoV1::Step(by), r);
        pen.draw(|surface| {
            let ink = widgets::round_button(surface, r, touch);
            widgets::icon(surface, sign, r.x + ROUND / 2, r.y + ROUND / 2, ink);
        });
        right = r.x - 8;
    }
    map
}

/// The letters that were typed for a place, at the right of the heading.
fn word(pen: &mut Pen<'_, '_>, guide: &ShellWelcomeV1) {
    const FIELD_H: i32 = 32;
    if guide.word.as_str().is_empty() {
        return;
    }
    let (th, live) = (pen.th, pen.live);
    let ink = if guide.found { th.ink } else { th.attention };
    let words = if guide.found {
        guide.word
    } else {
        format::text(format_args!("{} は見つかりません", guide.word.as_str()))
    };
    let w = paint::measure(words.as_str(), th.text(13, ink)).min(300);
    let r = ShellRect {
        x: pen.w - PAD - w - 52,
        y: 46 - FIELD_H / 2,
        w: w + 52,
        h: FIELD_H,
    };
    let cy = r.y + FIELD_H / 2;
    pen.tile(r, 20);
    pen.icon(Icon::Search, (r.x + 18, cy), th.ink_soft);
    pen.words((r.x + 34, cy), (13, ink, false), words.as_str(), w);
    pen.draw(|surface| {
        let caret = ShellRect {
            x: r.x + 36 + w,
            y: cy - 8,
            w: 2,
            h: 16,
        };
        paint::fill_rect(surface, caret, live);
    });
}

/// What the city under the pointer is called, and what time it is there.
fn tag(
    pen: &mut Pen<'_, '_>,
    card: &ShellWelcomeCardV1<'_>,
    map: ShellRect,
    (place, city): (usize, usize),
) {
    const TAG_H: i32 = 26;
    let Some(place) = PLACES.get(place) else {
        return;
    };
    let Some((x, y)) = place.spot(map, city) else {
        return;
    };
    let words = if card.wall_clock_s == 0 {
        format::plain(place.city(city))
    } else {
        let local = format::local_seconds(card.wall_clock_s, place.minutes);
        let time = format::clock_hm(local);
        format::text(format_args!("{}  {}", place.city(city), time.as_str()))
    };
    // It stands out from grains of every brightness: the ground of the sheet
    // is its ink, and the ink its ground.
    let (ground, ink) = (pen.th.ink, pen.th.card);
    let w = paint::measure(words.as_str(), pen.th.text(12, ink)) + 20;
    let above = y as i32 - TAG_H - 9;
    let r = ShellRect {
        x: (x as i32 - w / 2).min(map.right() - w).max(map.x),
        y: if above < map.y { y as i32 + 9 } else { above },
        w,
        h: TAG_H,
    };
    pen.draw(|surface| paint::fill_round_rect(surface, r, 8, ground, 255));
    let cy = r.y + TAG_H / 2;
    pen.words((r.x + 10, cy), (12, ink, false), words.as_str(), w - 18);
}

// ---- the keyboard ------------------------------------------------------------------

/// Returns where its two choices are.
fn keys(pen: &mut Pen<'_, '_>, card: &ShellWelcomeCardV1<'_>, h: i32) -> Vec<ShellRect> {
    const CARD_H: i32 = 70;
    const GAP: i32 = 16;
    /// What was read, under the keyboard.
    const LINE_H: i32 = 34;
    /// A keyboard that is lower can not be read.
    const BOARD_LEAST: i32 = 90;
    let (th, guide, live) = (pen.th, card.guide, pen.live);
    let top = head(
        pen,
        h,
        "キーボードを選んでください",
        "P の右にあるキーを見てください。印字で見分けられます。",
    );
    let wide = (pen.w - PAD * 2 - GAP) / 2;
    let mut seats = Vec::with_capacity(KEYBOARDS.len());
    for (at, kind) in KEYBOARDS.into_iter().enumerate() {
        let r = ShellRect {
            x: PAD + at as i32 * (wide + GAP),
            y: top,
            w: wide,
            h: CARD_H,
        };
        seats.push(r);
        let touch = pen.part(ShellWelcomeDoV1::Keyboard(kind), r);
        let chosen = guide.keyboard == kind;
        pen.tile(r, if chosen { 24 } else { 14 } + touch.wash() / 2);
        let (cy, down) = (r.y + CARD_H / 2, i32::from(touch == Touch::Pressed));
        let (name, about, beside) = match kind {
            ShellKeyboardV1::Jis => ("日本語配列", "変換・無変換・かなキーがある", "@"),
            ShellKeyboardV1::Us => ("英語配列", "変換・無変換・かなキーがない", "["),
        };
        let mut x = r.x + 18;
        for (letter, told) in [("P", false), (beside, true)] {
            cap(pen, (x, cy + down), letter, told.then_some(live));
            x += CAP + 4;
        }
        x += 14;
        let ink = if chosen { th.ink } else { th.ink_soft };
        let room = r.right() - 10 - x;
        pen.words((x, cy - 11 + down), (15, ink, true), name, room);
        let about_ink = if chosen { th.ink_soft } else { th.ink_faint };
        pen.words((x, cy + 13 + down), (12, about_ink, false), about, room);
    }

    let mut below = top + CARD_H + 20;
    let room = h - below - LINE_H;
    if room >= BOARD_LEAST {
        let mut w = (pen.w - PAD * 2).min(room * 326 / 100);
        while w > 100 && stage::keys_height(w) > room {
            w -= 1;
        }
        let board = ShellRect {
            x: (pen.w - w) / 2,
            y: below,
            w,
            h: stage::keys_height(w),
        };
        pen.draw(|surface| stage::keys(surface, board, guide.keyboard, live, guide.down));
        below = board.bottom();
    }
    let read: Cow<'static, str> = match guide.down {
        None => "押したキーが光ります。印字と違うキーが光ったら、もう一方です。".into(),
        Some(" ") => "いま押したのは、空白のキーです。".into(),
        Some(stage::YEN_OR_BAR) => "いま押したキーは「¥」か「_」のどちらかです。".into(),
        Some(name) => {
            alloc::format!("いま押したキーは「{name}」です。印字と違えば、もう一方です。").into()
        }
    };
    let (cx, cy) = (pen.w / 2, below + (h - below) / 2);
    let ink = if guide.down.is_some() {
        th.ink
    } else {
        th.ink_soft
    };
    let room = pen.w - PAD * 2;
    pen.in_middle((cx, cy), (12, ink, false), &read, room);
    seats
}

/// The side of a key that is drawn by itself.
const CAP: i32 = 36;

/// A key with `letter` on it from `x`, its middle at `cy`; `told` is the
/// light of the one to look for.
fn cap(pen: &mut Pen<'_, '_>, (x, cy): (i32, i32), letter: &str, told: Option<Rgb>) {
    let th = pen.th;
    let r = ShellRect {
        x,
        y: cy - CAP / 2,
        w: CAP,
        h: CAP,
    };
    let (ground, ink) = match told {
        Some(live) => (live, paint::ink_on(live)),
        None => (
            paint::mix(th.card, th.line, if th.dark() { 0.18 } else { 0.12 }),
            th.ink_soft,
        ),
    };
    pen.draw(|surface| {
        paint::fill_round_rect(surface, r, 8, ground, 255);
        if surface.th.outlined() {
            widgets::outline(surface, r, 8);
        }
    });
    pen.in_middle((x + CAP / 2, cy), (16, ink, true), letter, CAP);
}

// ---- the look ----------------------------------------------------------------------

/// Returns where the looks are, and where the lights are.
fn looks(pen: &mut Pen<'_, '_>, card: &ShellWelcomeCardV1<'_>, h: i32) -> [Vec<ShellRect>; 2] {
    const GAP: i32 = 18;
    const LABEL_H: i32 = 30;
    let guide = card.guide;
    let top = head(
        pen,
        h,
        "見た目を選んでください",
        "選ぶと、この画面と後ろの海がすぐ変わります。",
    );
    let wide = (pen.w - PAD * 2 - GAP * 3) / 4;
    // On a low screen the pictures speak for themselves.
    let room = h - top - (LABEL_H + NAME_H) * 2;
    let told = room >= 100;
    let label_h = if told { LABEL_H } else { 8 };
    let room = (h - top - (label_h + NAME_H) * 2).max(50);
    let (high, low) = ((room * 3 / 5).min(122), (room * 2 / 5).min(84));
    let scene = Scene::of(card.layout);
    let (layout, accent) = (card.layout, card.cfg.accent());
    let tile = |at: usize, y: i32, h: i32| ShellRect {
        x: PAD + at as i32 * (wide + GAP),
        y,
        w: wide,
        h,
    };
    let mut seats = [Vec::new(), Vec::new()];
    let mut y = top - 6;

    if told {
        label(pen, y + LABEL_H / 2 - 3, "画面", !guide.lower);
    }
    y += label_h;
    for (at, preset) in ShellThemePresetV1::ALL.into_iter().enumerate() {
        let r = tile(at, y, high);
        seats[0].push(r);
        let does = ShellWelcomeDoV1::Look(preset);
        picture(pen, r, does, (preset.said(), guide.preset == preset), |s| {
            stage::look(s, r, preset, scene, accent);
        });
    }
    y += high + NAME_H + 6;

    if told {
        label(pen, y + LABEL_H / 2 - 3, "空の光", guide.lower);
    }
    y += label_h;
    for (at, light) in ShellLightV1::ALL.into_iter().enumerate() {
        let r = tile(at, y, low);
        seats[1].push(r);
        let does = ShellWelcomeDoV1::Light(light);
        let (there, live) = scene.lit(light, layout);
        picture(pen, r, does, (light.said(), guide.light == light), |s| {
            stage::sky(s, r, there, live);
        });
    }
    seats
}

/// How round the pictures are, and the room for the name under one.
const PICTURE_R: i32 = 10;
const NAME_H: i32 = 26;

/// What a row of pictures is about; `lit` while the arrows choose in it.
fn label(pen: &mut Pen<'_, '_>, cy: i32, name: &str, lit: bool) {
    let ink = if lit { pen.th.ink } else { pen.th.ink_soft };
    pen.words((PAD, cy), (12, ink, true), name, 200);
}

/// A picture that can be chosen, with its name under it.
fn picture(
    pen: &mut Pen<'_, '_>,
    r: ShellRect,
    does: ShellWelcomeDoV1,
    (name, chosen): (&str, bool),
    draw: impl FnOnce(&mut Surface<'_>),
) {
    let th = pen.th;
    let touch = pen.part(
        does,
        ShellRect {
            h: r.h + NAME_H,
            ..r
        },
    );
    pen.draw(|surface| {
        stage::rounded(surface, r, PICTURE_R, th.card, draw);
        if th.outlined() {
            widgets::outline(surface, r, PICTURE_R);
        }
        if touch != Touch::Rest && !chosen {
            let alpha = if touch == Touch::Hover { 70 } else { 130 };
            paint::stroke_round_rect(surface, grown(r, 3), PICTURE_R + 3, th.line, alpha);
        }
    });
    let ink = match (chosen, touch) {
        (true, _) => th.ink,
        (false, Touch::Rest) => th.ink_soft,
        (false, _) => paint::mix(th.ink_soft, th.ink, 0.6),
    };
    let at = (r.x + r.w / 2, r.bottom() + 15);
    pen.in_middle(at, (12, ink, chosen), name, r.w);
}

// ---- what there is to know ---------------------------------------------------------

fn ready(pen: &mut Pen<'_, '_>, card: &ShellWelcomeCardV1<'_>, h: i32) {
    const GAP: i32 = 16;
    const INSET: i32 = 7;
    /// How much lighter its cards are than the sheet.
    const WASH: u8 = 14;
    let (th, live) = (pen.th, pen.live);
    let top = head(
        pen,
        h,
        "準備ができました",
        "あとは、この3つだけ。選んだことは、設定からいつでも変えられます。",
    );
    let wide = (pen.w - PAD * 2 - GAP * 2) / 3;
    // Two lines are under each name.
    let high = (h - top - INSET - 98).clamp(50, 224);
    let scene = Scene::of(card.layout);
    let clock = match card.wall_clock_s {
        0 => ShellText::EMPTY,
        at => format::clock_hm(format::local_seconds(at, card.layout.utc_offset_min)),
    };
    let about = [
        (
            "ドックから開く",
            [
                "印を押すとアプリが開きます。",
                "右クリックで並べ方を変えます。",
            ],
        ),
        (
            "打って探す",
            [
                "この画面で文字を打つだけです。",
                "アプリもファイルも見つかります。",
            ],
        ),
        (
            "棚から増やす",
            [
                "使いたいアプリを棚から入れます。",
                "入れる前の状態にも戻せます。",
            ],
        ),
    ];
    // A sentence has a line of its own. How wide it is differs with the
    // face: all of them are as large as the longest one allows.
    let room = wide - 34;
    let px = [12, 11, 10, 9]
        .into_iter()
        .find(|px| {
            let style = th.text(*px, th.ink_soft);
            let mut all = about.iter().flat_map(|(_, words)| words);
            all.all(|one| paint::measure(one, style) <= room)
        })
        .unwrap_or(9);
    for (at, (name, words)) in about.into_iter().enumerate() {
        let r = ShellRect {
            x: PAD + at as i32 * (wide + GAP),
            y: top,
            w: wide,
            h: h - top,
        };
        pen.tile(r, WASH);
        let view = ShellRect {
            x: r.x + INSET,
            y: r.y + INSET,
            w: r.w - INSET * 2,
            h: high,
        };
        let around = paint::mix(th.card, th.line, f32::from(WASH) / 255.0);
        pen.draw(|surface| {
            stage::rounded(surface, view, TILE_R - 4, around, |s| match at {
                0 => dock(s, view, scene, card.cfg, clock.as_str(), live),
                1 => finds(s, view, card.layout, live),
                _ => shelf(s, view, &th, live),
            });
        });
        let x = r.x + 18;
        pen.words((x, view.bottom() + 27), (15, th.ink, true), name, r.w - 30);
        for (line, words) in words.into_iter().enumerate() {
            let cy = view.bottom() + 52 + line as i32 * 19;
            pen.words((x, cy), (px, th.ink_soft, false), words, room);
        }
    }
}

/// The dock as it is set, near enough to see its signs.
fn dock(
    surface: &mut Surface<'_>,
    r: ShellRect,
    scene: Scene,
    cfg: &ShellConfigV1,
    now: &str,
    live: Rgb,
) {
    // The whole screen, larger than the picture: only the part around the
    // dock is to be seen.
    let (w, h) = (r.w * 5 / 2, r.h * 5 / 2);
    let screen = ShellRect {
        x: match cfg.dock.place {
            ShellDockPlaceV1::Left => r.x,
            ShellDockPlaceV1::Bottom => r.x + (r.w - w) / 2,
            ShellDockPlaceV1::Right => r.right() - w,
        },
        y: match cfg.dock.place {
            ShellDockPlaceV1::Bottom => r.bottom() - h,
            _ => r.y + (r.h - h) / 2,
        },
        w,
        h,
    };
    stage::desk(surface, screen, scene, &cfg.dock, now, live);
}

/// The search with a word in it, and what it found, as it looks there.
fn finds(surface: &mut Surface<'_>, r: ShellRect, layout: &ShellLayoutV1, live: Rgb) {
    let hour = layout.desk.map_or(20.0, |desk| desk.hour());
    home::draw_small(surface, r, hour, home::Air::of(layout));
    let (th, look) = (surface.th, Look::of(&layout.theme));
    let high = (r.h * 66 / 100).min(120);
    let pane = ShellRect {
        x: r.x + r.w * 11 / 100,
        y: r.y + (r.h - high) * 46 / 100,
        w: r.w * 78 / 100,
        h: high,
    };
    paint::fill_round_rect(surface, grown(pane, 4), 14, [0; 3], 40);
    paint::fill_round_rect(surface, pane, 10, look.ground, 250);
    paint::stroke_round_rect(surface, pane, 10, look.edge, look.edge_alpha.max(30));
    // The line that is typed, and what is found: on a low picture one.
    let rows = if high < 84 { 2 } else { 3 };
    let line = (pane.h - 8) / rows;
    let cy = pane.y + 4 + line / 2;
    widgets::icon_small(surface, Icon::Search, pane.x + 17, cy, th.ink_soft);
    let style = th.text(13, th.ink);
    let x = pane.x + 32;
    let w = paint::text(surface, x, th.text_top(cy, 13), style, "メモ", 80);
    let caret = ShellRect {
        x: x + w + 2,
        y: cy - 7,
        w: 2,
        h: 14,
    };
    paint::fill_rect(surface, caret, live);
    let found = [Icon::Note, Icon::Gear].into_iter().enumerate();
    for (at, icon) in found.take(rows as usize - 1) {
        let row = ShellRect {
            x: pane.x + 5,
            y: pane.y + 4 + line * (at as i32 + 1),
            w: pane.w - 10,
            h: line - 1,
        };
        let cy = row.y + row.h / 2;
        let ink = if at == 0 {
            paint::fill_round_rect(surface, row, 6, look.edge, look.wash);
            th.ink
        } else {
            th.ink_soft
        };
        widgets::icon_small(surface, icon, row.x + 13, cy, ink);
        if at == 0 {
            let style = th.text(12, ink);
            let _ = paint::text(surface, row.x + 28, th.text_top(cy, 12), style, "メモ", 90);
        } else {
            bar(surface, (row.x + 28, cy), row.w * 34 / 100, ink, 150);
        }
    }
}

/// A line of words, as a bar.
fn bar(surface: &mut Surface<'_>, (x, cy): (i32, i32), w: i32, color: Rgb, alpha: u8) {
    let r = ShellRect {
        x,
        y: cy - 1,
        w,
        h: 3,
    };
    paint::fill_round_rect(surface, r, 1, color, alpha);
}

/// The shelf: programs that are in and one that goes in, over the points
/// there is a way back to.
fn shelf(surface: &mut Surface<'_>, r: ShellRect, th: &ShellThemeV1, live: Rgb) {
    const TILE: i32 = 36;
    const GAP: i32 = 9;
    paint::fill_rect(surface, r, th.card);
    let glow = (
        r.x as f32 + r.w as f32 * 0.74,
        r.y as f32 + r.h as f32 * 0.34,
    );
    let reach = r.w as f32 * 0.42;
    paint::radial_glow(surface, r, glow.0, glow.1, reach, live, 62, (0.0, 0.0));
    let signs = [Icon::Note, Icon::Clock, Icon::Folder, Icon::Parcel];
    let long = signs.len() as i32 * TILE + (signs.len() as i32 - 1) * GAP;
    let (left, top) = (r.x + (r.w - long) / 2, r.y + r.h * 34 / 100 - TILE / 2);
    for (at, sign) in signs.into_iter().enumerate() {
        let new = at + 1 == signs.len();
        let tile = ShellRect {
            x: left + at as i32 * (TILE + GAP),
            y: top - if new { 5 } else { 0 },
            w: TILE,
            h: TILE,
        };
        let (ground, ink) = if new {
            (live, paint::ink_on(live))
        } else {
            (paint::mix(th.card, th.line, 0.1), th.ink)
        };
        paint::fill_round_rect(surface, tile, 10, ground, 255);
        widgets::icon(surface, sign, tile.x + TILE / 2, tile.y + TILE / 2, ink);
    }
    // The points: the one before the last is gone back to.
    const POINTS: usize = 5;
    let y = r.y as f32 + r.h as f32 * 0.8;
    let (from, to) = (r.x as f32 + 26.0, r.right() as f32 - 26.0);
    let step = (to - from) / (POINTS - 1) as f32;
    paint::line(surface, (from, y), (to, y), 1.4, th.line, 44);
    for at in 0..POINTS {
        let x = from + step * at as f32;
        let now = at + 2 == POINTS;
        if now {
            paint::fill_circle(surface, x, y, 8.0, live, 60);
        }
        let (radius, color) = match at {
            _ if now => (4.6, live),
            at if at + 1 == POINTS => (3.4, paint::mix(th.card, th.line, 0.34)),
            _ => (3.4, paint::mix(th.card, th.line, 0.68)),
        };
        paint::fill_circle(surface, x, y, radius, color, 255);
    }
    // The way back, an arc from the last one to the one before.
    let (a, b) = (
        from + step * (POINTS - 1) as f32,
        from + step * (POINTS - 2) as f32,
    );
    let high = |t: f32| 4.0 * t * (1.0 - t) * 15.0 + 7.0;
    let at = |t: f32| (dots::lerp(a, b, t), y - high(t));
    let mut last = at(0.0);
    for step in 1..=12 {
        let next = at(step as f32 / 12.0);
        paint::line(surface, last, next, 1.5, live, 230);
        last = next;
    }
    for (dx, dy) in [(1.0, -5.0), (5.4, -0.6)] {
        paint::line(surface, last, (last.0 + dx, last.1 + dy), 1.5, live, 230);
    }
}

// ---- the foot ----------------------------------------------------------------------

fn foot(pen: &mut Pen<'_, '_>, card: &ShellWelcomeCardV1<'_>) {
    const BUTTON_H: i32 = 34;
    let (th, guide) = (pen.th, card.guide);
    let cy = FOOT_H / 2 - 2;
    let last = guide.page == ShellWelcomePageV1::Ready;
    let sized = |label: &str, least: i32| (widgets::button_width(&th, label) + 16).max(least);
    let button = |x: i32, w: i32| ShellRect {
        x,
        y: cy - BUTTON_H / 2,
        w,
        h: BUTTON_H,
    };
    let next = if last { "はじめる" } else { "次へ" };
    let w = sized(next, 108);
    let r = button(pen.w - PAD - w, w);
    press(
        pen,
        guide,
        r,
        next,
        ButtonLevel::Primary,
        ShellWelcomeDoV1::Next,
    );
    if guide.page != ShellWelcomePageV1::Place {
        let w = sized("戻る", 84);
        let r = button(r.x - 10 - w, w);
        press(
            pen,
            guide,
            r,
            "戻る",
            ButtonLevel::Normal,
            ShellWelcomeDoV1::Back,
        );
    }
    if !last {
        // Its words stand on the edge of the page's.
        let w = sized("とばす", 0);
        let r = button(
            PAD - (w - paint::measure("とばす", th.text(12, th.ink))) / 2,
            w,
        );
        press(
            pen,
            guide,
            r,
            "とばす",
            ButtonLevel::Quiet,
            ShellWelcomeDoV1::Skip,
        );
    }
    // How far it is: the one of this page is long and lit.
    const DOT: f32 = 7.0;
    const LONG: f32 = 24.0;
    const GAP: f32 = 8.0;
    let at = guide.dot.now(card.now_ms);
    let count = ShellWelcomePageV1::ALL.len();
    let long = DOT * (count - 1) as f32 + LONG + GAP * (count - 1) as f32;
    let mut x = (pen.w as f32 - long) / 2.0;
    let live = pen.live;
    for page in 0..count {
        let near = 1.0 - libm::fabsf(at - page as f32).min(1.0);
        let w = dots::lerp(DOT, LONG, near);
        let r = ShellRect {
            x: libm::roundf(x) as i32,
            y: cy - DOT as i32 / 2,
            w: libm::roundf(x + w) as i32 - libm::roundf(x) as i32,
            h: DOT as i32,
        };
        pen.draw(|surface| {
            let rest = if surface.th.outlined() { 150 } else { 54 };
            paint::fill_round_rect(surface, r, r.h / 2, surface.th.line, rest);
            let lit = (255.0 * near) as u8;
            paint::fill_round_rect(surface, r, r.h / 2, live, lit);
        });
        x += w + GAP;
    }
}

/// A button of the foot, with a ring while the keyboard is on it.
fn press(
    pen: &mut Pen<'_, '_>,
    guide: &ShellWelcomeV1,
    r: ShellRect,
    label: &str,
    level: ButtonLevel,
    does: ShellWelcomeDoV1,
) {
    pen.button_in(r, label, level, does);
    if guide.focus == Some(does) {
        let live = pen.live;
        pen.draw(|surface| {
            paint::stroke_round_band(surface, grown(r, 4), 11, 2, live, 255);
        });
    }
}
