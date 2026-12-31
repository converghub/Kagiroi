//! The dock of a desk: the signs of what can be opened and of what runs,
//! under the windows that were put away, on a piece of dark glass at an edge
//! of the screen.
//!
//! This is the dock as a thing that moves: where every sign stands, how it
//! answers the pointer and the keyboard, and its image. It knows nothing of
//! the running system. `ui::shell_dock` tells it what stands on it
//! (`stands`), hands it the pointer and the clock, shows the image and does
//! what comes out ([`ShellDockDoV1`]).
//!
//! The signs stand on an axis at rest. Pointing stretches that axis around
//! the pointer, and the point under the pointer stays where it is: the sign
//! that is pointed at never slides away from under it, and what the pointer
//! is over can be read from the signs at rest.
//!
//! Lengths are in the shell's units, as `f32`; only the image and what comes
//! from outside (the pointer) is in device pixels.

use super::alloc::string::String;
use super::alloc::sync::Arc;
use super::alloc::vec::Vec;
use super::carry;
use super::home::ShellDockPlaceV1;
use super::layout::ShellRect;
use super::paint;
use super::pixels::{Image, Place, Rgb, mix};
use super::sign::{SIGN_MAX_PARTS, Sign};
use super::theme::ShellThemeV1;
use super::update_picture::ShellPictureV1;

/// Between two signs, between the signs and the edge of the glass, and
/// between the glass and the edge of the screen.
const GAP: f32 = 6.0;
const PAD: f32 = 8.0;
pub(super) const EDGE: f32 = 12.0;
/// The place the line between the two parts takes.
const RULE_W: f32 = 18.0;
/// What the dock takes of the screen beside its signs, with what the work
/// area keeps off it.
pub(super) const SHELL_DOCK_AROUND: u8 = 12 + 8 * 2 + 8;
/// How far around the pointer the axis stretches, in signs.
const REACH: f32 = 2.7;
/// A window put away is this much wider than a sign, or than one at a side.
const SMALL_W: f32 = 1.36;
const SMALL_W_AT_SIDE: f32 = 0.9;
const SMALL_H: f32 = 0.92;
/// The round of a sign's block, and the share of it the sign takes.
const ROUND: f32 = 0.24;
const SIGN_SHARE: f32 = 0.83;
/// What a kept picture of a sign has around its block, for the shadow.
const MARGIN: f32 = 0.24;
/// The name beside a sign: its height, and how far off it stands.
const NAME_H: f32 = 27.0;
const NAME_AWAY: f32 = 11.0;
/// How round its plate is, and what it is of.
const NAME_R: f32 = 9.0;
const PLATE: Rgb = [0xF0, 0xF0, 0xF3];
/// What the image has around the glass, for its shadow.
const AROUND: f32 = 30.0;
/// The pointer has to go this far before a press carries the sign along.
const CARRY_AFTER: f32 = 5.0;
/// How far above the glass a carried sign still finds a place on it, and
/// how far it has to be for the dock to let it go.
const KEEPS: f32 = 44.0;
const LETS_GO: f32 = 86.0;
/// One leap of a sign whose program is on its way, and its height.
const LEAP_MS: u64 = 560;
const LEAP_H: f32 = 0.62;
/// A sign does not leap longer than this, whatever became of its program.
const LEAP_MOST_MS: u64 = 20_000;
/// How fast things find their place (per second, in `near`).
const FAST: f32 = 15.0;
/// A sign that is let go of comes apart in grains of its light, for so long.
const PUFF_MS: u64 = 560;
const PUFF_GRAINS: u32 = 90;

pub const SHELL_DOCK_SIZES: core::ops::RangeInclusive<u8> = 38..=76;
pub const SHELL_DOCK_GROWS: core::ops::RangeInclusive<u8> = 120..=220;

/// Longest name of a package the dock keeps a place for.
const NAME_MAX: usize = 24;

/// The name of a package, kept in the composition.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellDockNameV1 {
    len: u8,
    bytes: [u8; NAME_MAX],
}

impl ShellDockNameV1 {
    /// `None` for what is no package's name.
    pub fn new(name: &str) -> Option<Self> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+');
        if name.is_empty() || name.len() > NAME_MAX || !name.bytes().all(plain) {
            return None;
        }
        let mut bytes = [0; NAME_MAX];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self {
            len: name.len() as u8,
            bytes,
        })
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

impl core::fmt::Debug for ShellDockNameV1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_str().fmt(f)
    }
}

/// What a place on the dock is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellDockKeyV1 {
    /// The desktop's own window of the files. The program of the store that
    /// shows them stands there too: one sign says 「ファイル」.
    Files,
    Shelf,
    Terminal,
    Settings,
    /// The notes the desktop itself keeps. They stand there while they are
    /// open, and for good once the person says so.
    Notes,
    /// A program, by the name of its package.
    Program(ShellDockNameV1),
    /// A program of the system image that runs, by its first window: it has
    /// no package to be kept by.
    Guest(u16),
    /// The line between the programs and what lies beyond it.
    Rule,
    /// A window that was put away.
    Small(u16),
}

impl ShellDockKeyV1 {
    /// Whether the person may keep it on the dock, move it and take it off.
    pub const fn is_kept(&self) -> bool {
        matches!(
            self,
            Self::Files
                | Self::Shelf
                | Self::Terminal
                | Self::Settings
                | Self::Notes
                | Self::Program(_)
        )
    }

    /// The word the composition keeps it by.
    pub fn word(&self) -> Option<&str> {
        match self {
            Self::Files => Some("@files"),
            Self::Shelf => Some("@shelf"),
            Self::Terminal => Some("@terminal"),
            Self::Settings => Some("@settings"),
            Self::Notes => Some("@notes"),
            Self::Program(name) => Some(name.as_str()),
            Self::Guest(_) | Self::Rule | Self::Small(_) => None,
        }
    }

    /// The place of a program, by the name of its package.
    pub fn of_program(name: &str) -> Option<Self> {
        match name {
            "files" => Some(Self::Files),
            name => ShellDockNameV1::new(name).map(Self::Program),
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "@files" => Self::Files,
            "@shelf" => Self::Shelf,
            "@terminal" => Self::Terminal,
            "@settings" => Self::Settings,
            "@notes" => Self::Notes,
            name => Self::of_program(name)?,
        })
    }

    const fn is_small(&self) -> bool {
        matches!(self, Self::Small(_))
    }
}

/// How something on the dock looks.
#[derive(Clone, Debug, PartialEq)]
pub enum ShellDockFaceV1 {
    Rule,
    /// The sign its package brought.
    Sign(Sign),
    /// A picture that fills the block, with the color it is remembered by:
    /// for a program that brought no sign.
    Picture(Image, Rgb),
    /// What a window showed when it was put away, and its program.
    Window(Image, Option<Arc<ShellDockFaceV1>>),
}

impl ShellDockFaceV1 {
    pub fn tone(&self) -> Rgb {
        match self {
            Self::Rule => [255; 3],
            Self::Sign(sign) => sign.tone,
            Self::Picture(_, tone) => *tone,
            Self::Window(_, of) => of.as_ref().map_or([0xB9, 0xBF, 0xD0], |of| of.tone()),
        }
    }
}

/// What stands for a program of the store: the sign its package brought
/// (`sign.rs`), else its picture.
pub fn shell_dock_face(sign: Option<&str>, picture: &ShellPictureV1) -> ShellDockFaceV1 {
    if let Some(sign) = sign.and_then(Sign::parse) {
        return ShellDockFaceV1::Sign(sign);
    }
    const SIDE: usize = 160;
    let tone = picture.tone();
    let mut image = Image::new(SIDE, SIDE);
    let (high, low) = (mix(tone, [16, 17, 22], 0.62), mix(tone, [10, 11, 15], 0.86));
    let shape = picture.shape().clamp(0.2, 5.0);
    let most = SIDE as f32 * 0.74;
    let (w, h) = if shape > 1.0 {
        (most / shape, most)
    } else {
        (most, most * shape)
    };
    let (x0, y0) = ((SIDE as f32 - w) / 2.0, (SIDE as f32 - h) / 2.0);
    for at in 0..SIDE * SIDE {
        let (x, y) = ((at % SIDE) as f32 + 0.5, (at / SIDE) as f32 + 0.5);
        image.lay(at, mix(high, low, y / SIDE as f32), 1.0);
        let (u, v) = ((x - x0) / w, (y - y0) / h);
        if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
            let [r, g, b, a] = picture.at(u, v, 1.0 / w);
            image.lay(at, [r as u8, g as u8, b as u8], a);
        }
    }
    ShellDockFaceV1::Picture(image, tone)
}

/// One thing that stands on the dock, as the running system says it is.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellDockItemV1 {
    pub key: ShellDockKeyV1,
    pub name: String,
    /// What is said behind its name.
    pub note: String,
    pub face: Arc<ShellDockFaceV1>,
    pub runs: bool,
    /// Its window is the one in front.
    pub front: bool,
    /// A number at its corner; 0 for none.
    pub count: u8,
}

/// How the person set the dock, and the screen it stands on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellDockLookV1 {
    /// The side of a sign, in units.
    pub size: u8,
    /// How large a sign grows under the pointer, in percent; 100 or less
    /// for not at all.
    pub grow: u8,
    pub place: ShellDockPlaceV1,
    pub hides: bool,
    /// Each sign stands on a block of its own.
    pub blocks: bool,
    pub motion: bool,
    /// Lines and full grounds, for eyes that need them.
    pub contrast: bool,
    /// The screen in device pixels, the pixels to a unit, and the part at
    /// the top the bar has, in units.
    pub screen: (i32, i32),
    pub scale: f32,
    pub bar: f32,
}

impl ShellDockLookV1 {
    fn units(&self) -> (f32, f32) {
        let scale = self.scale.max(0.25);
        (self.screen.0 as f32 / scale, self.screen.1 as f32 / scale)
    }

    fn flat(&self) -> bool {
        self.place == ShellDockPlaceV1::Bottom
    }
}

/// The block of a sign, as a window comes out of it and goes back into it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellDockBlockV1 {
    /// The whole block, in device pixels.
    pub at: ShellRect,
    pub tone: Rgb,
    /// The dock lies along the bottom, not at a side.
    pub flat: bool,
    /// It is a window's own, where that lies put away, not its program's.
    pub small: bool,
}

/// What comes of the pointer and the keys.
#[derive(Clone, Debug, PartialEq)]
pub enum ShellDockDoV1 {
    /// A sign was pressed.
    Open(ShellDockKeyV1),
    /// The menu of a sign, or of the dock itself (`None`), at a place in
    /// device pixels: its foot, or its near side, comes there.
    Menu(Option<ShellDockKeyV1>, (i32, i32)),
    /// This sign got another place: the signs that can be kept, in their
    /// new order.
    Order(ShellDockKeyV1, Vec<ShellDockKeyV1>),
    /// A sign was pulled off, and let go at a place in device pixels.
    Off(ShellDockKeyV1, (i32, i32)),
    /// The line was pulled: the signs are this large now.
    Size(u8),
}

/// A key while the dock has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellDockMoveV1 {
    Next,
    Back,
    Open,
    Menu,
}

#[derive(Clone, Copy, Debug)]
struct Leap {
    from_ms: u64,
    /// The leaps that were whole when its window came.
    ends_after: Option<u64>,
}

/// One thing on the dock, and where it is on its way.
struct Stand {
    item: ShellDockItemV1,
    fresh: bool,
    gone: bool,
    /// 0 while it is not there, 1 when it is.
    there: f32,
    /// Its place on the axis at rest, how far it still is from it, and the
    /// length it has there.
    n: f32,
    off: f32,
    len: f32,
    /// Where it was drawn, in units of the screen.
    at: Place,
    /// Its place on the screen's axis at rest.
    rest: f32,
    line: f32,
    leap: Option<Leap>,
    up: f32,
    /// How far each part of its sign is on its way, and how fast.
    parts: [(f32, f32); SIGN_MAX_PARTS],
    /// How long the pointer has been on it, or off it.
    since_ms: f32,
    stirred: bool,
    /// Its picture at rest and at its largest.
    small: Option<Kept>,
    large: Option<Kept>,
}

/// A picture of something on the dock: the block it stands on, in pixels,
/// and what lies around that for the shadow.
struct Kept {
    block: (u32, u32),
    margin: f32,
    image: Image,
}

/// What a sign leaves behind for a moment: where it was let go, how large it
/// was, its light, and when.
struct Puff {
    at: (f32, f32),
    side: f32,
    tone: Rgb,
    from_ms: u64,
}

impl Stand {
    fn new(item: ShellDockItemV1, there: f32) -> Self {
        Self {
            item,
            fresh: true,
            gone: false,
            there,
            n: 0.0,
            off: 0.0,
            len: 0.0,
            at: Place::new(0.0, 0.0, 0.0, 0.0),
            rest: 0.0,
            line: 0.0,
            leap: None,
            up: 0.0,
            parts: [(0.0, 0.0); SIGN_MAX_PARTS],
            since_ms: 0.0,
            stirred: false,
            small: None,
            large: None,
        }
    }

    fn is_rule(&self) -> bool {
        self.item.key == ShellDockKeyV1::Rule
    }

    /// The middle of its place on the screen's axis at rest.
    fn middle(&self) -> f32 {
        self.rest + self.len / 2.0
    }

    /// Moves the parts of its sign towards where they are with the pointer
    /// on it (`on`), as if on springs. True while one still moves.
    fn stir(&mut self, on: bool, dt: f32, motion: bool) -> bool {
        let ShellDockFaceV1::Sign(sign) = &*self.item.face else {
            return false;
        };
        if sign.is_still() {
            return false;
        }
        self.since_ms = if on == self.stirred {
            (self.since_ms + dt * 1000.0).min(10_000.0)
        } else {
            0.0
        };
        self.stirred = on;
        let mut moves = false;
        for (at, (v, speed)) in self.parts.iter_mut().enumerate().take(sign.parts()) {
            let waits = f32::from(sign.wait_ms(at));
            let to = if on && self.since_ms >= waits {
                1.0
            } else {
                0.0
            };
            if !motion {
                (*v, *speed) = (to, 0.0);
                continue;
            }
            let steps = (libm::ceilf(dt / 0.004) as usize).clamp(1, 12);
            let step = dt / steps as f32;
            for _ in 0..steps {
                *speed += (-196.0 * (*v - to) - 15.4 * *speed) * step;
                *v += *speed * step;
            }
            if libm::fabsf(*v - to) < 0.002 && libm::fabsf(*speed) < 0.02 {
                (*v, *speed) = (to, 0.0);
            } else {
                moves = true;
            }
            moves |= on && self.since_ms < waits;
        }
        moves
    }

    fn is_stirred(&self) -> bool {
        self.stirred || self.parts.iter().any(|part| part.0 != 0.0)
    }
}

#[derive(Clone, Copy, Debug)]
struct Press {
    key: Option<ShellDockKeyV1>,
    from: (f32, f32),
}

#[derive(Clone, Copy, Debug)]
enum Carry {
    Sign {
        key: ShellDockKeyV1,
        at: (f32, f32),
        inside: bool,
        off: bool,
    },
    /// The line: where the pull began, and the size then.
    Rule { from: f32, size: f32, now: f32 },
}

/// The name beside the sign that is pointed at.
#[derive(Default)]
struct Name {
    text: String,
    note: String,
    /// The words, drawn once.
    words: Image,
    w: f32,
    x: f32,
    y: f32,
    shown: f32,
}

/// The dock as it stands now.
pub struct ShellAppDockV1 {
    look: Option<ShellDockLookV1>,
    stands: Vec<Stand>,
    /// What the system said while a sign was carried.
    later: Option<Vec<ShellDockItemV1>>,
    /// The side of a sign now, how far the axis is stretched and around
    /// where, and how far the dock is away.
    b: f32,
    m: f32,
    p: f32,
    away: f32,
    /// Where the pointer or the keyboard is on the axis.
    aim: Option<f32>,
    hot: Option<ShellDockKeyV1>,
    pointer: (f32, f32),
    at_edge: bool,
    /// The keyboard is on the dock.
    keys: bool,
    /// The sign whose menu is open; `Some(None)` for the dock's own.
    menu: Option<Option<ShellDockKeyV1>>,
    press: Option<Press>,
    carry: Option<Carry>,
    puffs: Vec<Puff>,
    name: Name,
    glass: Place,
    last_ms: u64,
    stale: bool,
}

/// `to`, or on the way there from `v`: the same way whatever the time
/// between two steps.
fn near(v: f32, to: f32, rate: f32, dt: f32) -> f32 {
    let next = to + (v - to) * libm::expf(-dt * rate);
    if libm::fabsf(next - to) < 0.004 {
        to
    } else {
        next
    }
}

impl Default for ShellAppDockV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellAppDockV1 {
    pub const fn new() -> Self {
        Self {
            look: None,
            stands: Vec::new(),
            later: None,
            b: 0.0,
            m: 0.0,
            p: 0.0,
            away: 0.0,
            aim: None,
            hot: None,
            pointer: (0.0, 0.0),
            at_edge: false,
            keys: false,
            menu: None,
            press: None,
            carry: None,
            puffs: Vec::new(),
            name: Name {
                text: String::new(),
                note: String::new(),
                words: Image {
                    w: 0,
                    h: 0,
                    px: Vec::new(),
                },
                w: 0.0,
                x: 0.0,
                y: 0.0,
                shown: 0.0,
            },
            glass: Place {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            last_ms: 0,
            stale: false,
        }
    }

    /// Takes how the dock is set. A new screen or scale puts everything in
    /// its place at once.
    pub fn set_look(&mut self, look: ShellDockLookV1) {
        if self.look == Some(look) {
            return;
        }
        let jumps = self.look.is_none_or(|old| {
            old.screen != look.screen || old.scale != look.scale || old.place != look.place
        });
        if self
            .look
            .is_none_or(|old| old.scale != look.scale || old.blocks != look.blocks)
        {
            self.forget_pictures();
        }
        self.look = Some(look);
        self.stale = true;
        if jumps {
            self.b = self.fitting();
            self.name.shown = 0.0;
            self.aim = None;
            self.hot = None;
            self.m = 0.0;
        }
    }

    fn forget_pictures(&mut self) {
        for stand in &mut self.stands {
            (stand.small, stand.large) = (None, None);
        }
        self.name.text.clear();
        self.name.words = Image::default();
    }

    /// Takes what stands on the dock now, in its order. What was there keeps
    /// its place and goes to the new one; what is new grows out of nothing.
    pub fn set_items(&mut self, items: Vec<ShellDockItemV1>) {
        if self.carry.is_some() {
            self.later = Some(items);
            return;
        }
        let first = self.stands.is_empty();
        let same = items.len() == self.stands.iter().filter(|s| !s.gone).count()
            && items
                .iter()
                .zip(self.stands.iter().filter(|s| !s.gone))
                .all(|(new, old)| *new == old.item);
        if same {
            return;
        }
        self.stale = true;
        let mut old: Vec<Option<Stand>> = core::mem::take(&mut self.stands)
            .into_iter()
            .map(Some)
            .collect();
        let order: Vec<ShellDockKeyV1> = old.iter().flatten().map(|s| s.item.key).collect();
        let mut next: Vec<Stand> = Vec::with_capacity(items.len() + 2);
        for item in items {
            let held = order.iter().position(|key| *key == item.key);
            match held.and_then(|at| old[at].take()) {
                Some(mut stand) => {
                    if stand.item.face != item.face {
                        (stand.small, stand.large) = (None, None);
                    }
                    stand.item = item;
                    stand.gone = false;
                    next.push(stand);
                }
                None => next.push(Stand::new(item, if first { 1.0 } else { 0.0 })),
            }
        }
        // What is no longer named shrinks where it stood.
        for (at, stand) in old.into_iter().enumerate() {
            let Some(mut stand) = stand else {
                continue;
            };
            stand.gone = true;
            let before = at
                .checked_sub(1)
                .and_then(|at| next.iter().position(|s| s.item.key == order[at]));
            next.insert(before.map_or(0, |at| at + 1), stand);
        }
        self.arrange(next);
        if self
            .hot
            .is_some_and(|hot| !self.stands.iter().any(|s| s.item.key == hot && !s.gone))
        {
            self.hot = None;
        }
    }

    /// Puts the stands in a new order; each goes on from where it is.
    fn arrange(&mut self, mut next: Vec<Stand>) {
        let mut at = 0.0;
        for stand in &mut next {
            let was = stand.n + stand.off;
            stand.off = if stand.fresh { 0.0 } else { was - at };
            stand.fresh = false;
            stand.n = at;
            at += stand.len;
        }
        self.stands = next;
    }

    /// The side a sign has when nothing is pointed at: the one that was set,
    /// or what the edge has room for.
    fn fitting(&self) -> f32 {
        let Some(look) = self.look else {
            return 0.0;
        };
        let (mut signs, mut rules) = (0.0, 0.0);
        for stand in self.stands.iter().filter(|s| !s.gone) {
            if stand.is_rule() {
                rules += RULE_W;
            } else {
                signs += self.width_of(&stand.item.key);
            }
        }
        let count = self
            .stands
            .iter()
            .filter(|s| !s.gone && !s.is_rule())
            .count() as f32;
        let (from, to) = self.span(&look);
        let room = to - from - 36.0 - PAD * 2.0 - rules - GAP * count;
        // At a side there is little room to grow into.
        let grows = if look.flat() || look.grow <= 100 {
            0.0
        } else {
            1.5
        };
        f32::from(look.size)
            .min(room / (signs + grows).max(1.0))
            .max(16.0)
    }

    /// How many signs wide something is.
    fn width_of(&self, key: &ShellDockKeyV1) -> f32 {
        let flat = self.look.is_some_and(|look| look.flat());
        match (key.is_small(), flat) {
            (true, true) => SMALL_W,
            (true, false) => SMALL_W_AT_SIDE,
            _ => 1.0,
        }
    }

    /// The part of the screen's edge the dock may take.
    fn span(&self, look: &ShellDockLookV1) -> (f32, f32) {
        let (w, h) = look.units();
        if look.flat() { (0.0, w) } else { (look.bar, h) }
    }

    /// How far a point is from the dock's edge of the screen, and where it
    /// is along it.
    fn axes(look: &ShellDockLookV1, (x, y): (f32, f32)) -> (f32, f32) {
        let (w, h) = look.units();
        match look.place {
            ShellDockPlaceV1::Bottom => (h - y, x),
            ShellDockPlaceV1::Left => (x, y),
            ShellDockPlaceV1::Right => (w - x, y),
        }
    }

    /// The place `long` along the edge from `from`, `thick` deep, `up` from
    /// the edge.
    fn place(look: &ShellDockLookV1, from: f32, long: f32, up: f32, thick: f32) -> Place {
        let (w, h) = look.units();
        match look.place {
            ShellDockPlaceV1::Bottom => Place::new(from, h - up - thick, long, thick),
            ShellDockPlaceV1::Left => Place::new(up, from, thick, long),
            ShellDockPlaceV1::Right => Place::new(w - up - thick, from, thick, long),
        }
    }

    /// The `n`th sign from the front, counted from 1. The line and what was
    /// put away beyond it are none.
    pub fn nth(&self, n: usize) -> Option<ShellDockKeyV1> {
        let signs = self.stands.iter().filter(|stand| !stand.gone);
        signs
            .map(|stand| stand.item.key)
            .take_while(|key| !matches!(key, ShellDockKeyV1::Rule | ShellDockKeyV1::Small(_)))
            .nth(n.checked_sub(1)?)
    }

    fn find(&self, key: ShellDockKeyV1) -> Option<&Stand> {
        self.stands.iter().find(|s| s.item.key == key)
    }

    /// Where a sign stands now, in device pixels: its middle, on the side
    /// that faces the screen.
    pub fn spot(&self, key: ShellDockKeyV1) -> Option<(i32, i32)> {
        let look = self.look?;
        let at = self.find(key).filter(|s| s.there > 0.0)?.at;
        let (x, y) = match look.place {
            ShellDockPlaceV1::Bottom => (at.x + at.w / 2.0, at.y),
            ShellDockPlaceV1::Left => (at.x + at.w, at.y + at.h / 2.0),
            ShellDockPlaceV1::Right => (at.x, at.y + at.h / 2.0),
        };
        Some(((x * look.scale) as i32, (y * look.scale) as i32))
    }

    /// The middle of a sign's block, in device pixels, and its half size.
    pub fn middle_of(&self, key: ShellDockKeyV1) -> Option<((i32, i32), i32)> {
        let look = self.look?;
        let at = self.find(key).filter(|s| s.there > 0.0)?.at;
        let px = |v: f32| (v * look.scale) as i32;
        Some((
            (px(at.x + at.w / 2.0), px(at.y + at.h / 2.0)),
            px(at.w.min(at.h) / 2.0),
        ))
    }

    /// The whole block of a sign, where it stands now. One that still makes
    /// its place, or shrinks in it, has its block there as large as at rest.
    pub fn block_of(&self, key: ShellDockKeyV1) -> Option<ShellDockBlockV1> {
        let look = self.look?;
        // One that was never laid out stands nowhere yet.
        let stand = self.find(key).filter(|s| s.at != Place::default())?;
        let (at, flat) = (stand.at, look.flat());
        let long = self.b * self.width_of(&key);
        let thick = self.b * if key.is_small() && flat { SMALL_H } else { 1.0 };
        // It keeps to the dock's side of the screen, and to its middle.
        let (w, h) = if flat { (long, thick) } else { (thick, long) };
        let (w, h) = (at.w.max(w), at.h.max(h));
        let (x, y) = match look.place {
            ShellDockPlaceV1::Bottom => (at.x + (at.w - w) / 2.0, at.y + at.h - h),
            ShellDockPlaceV1::Left => (at.x, at.y + (at.h - h) / 2.0),
            ShellDockPlaceV1::Right => (at.x + at.w - w, at.y + (at.h - h) / 2.0),
        };
        let px = |v: f32| libm::roundf(v * look.scale) as i32;
        Some(ShellDockBlockV1 {
            at: ShellRect {
                x: px(x),
                y: px(y),
                w: px(w),
                h: px(h),
            },
            tone: stand.item.face.tone(),
            flat,
            small: key.is_small(),
        })
    }

    /// What of the dock lies at a point of the screen, in units: `None`
    /// beside it, `Some(None)` on its glass past the last sign.
    fn under(&self, at: (f32, f32)) -> Option<Option<ShellDockKeyV1>> {
        let look = self.look?;
        if self.away > 0.5 || self.stands.is_empty() {
            return None;
        }
        let (across, along) = Self::axes(&look, at);
        let (from, long) = if look.flat() {
            (self.glass.x, self.glass.w)
        } else {
            (self.glass.y, self.glass.h)
        };
        if along < from - 4.0 || along > from + long + 4.0 || across < 0.0 {
            return None;
        }
        let stand = self
            .stands
            .iter()
            .find(|s| along >= s.rest && along < s.rest + s.len);
        let top = EDGE + PAD * 2.0 + self.b;
        // A sign that has grown is the pointer's up to its own top.
        let reach = match stand {
            Some(stand) if !stand.is_rule() => {
                let deep = if look.flat() { stand.at.h } else { stand.at.w };
                top.max(EDGE + PAD + deep + 4.0)
            }
            _ => top,
        };
        if across > reach {
            return None;
        }
        Some(stand.or_else(|| {
            let first = self.stands.first()?;
            if along < first.rest {
                Some(first)
            } else {
                self.stands.last()
            }
        }))
        .map(|stand| stand.map(|s| s.item.key))
    }

    fn units_at(&self, x: i32, y: i32) -> Option<(f32, f32)> {
        let look = self.look?;
        Some((
            (x as f32 + 0.5) / look.scale.max(0.25),
            (y as f32 + 0.5) / look.scale.max(0.25),
        ))
    }

    /// True when the pointer at a pixel of the screen is the dock's.
    pub fn covers(&self, x: i32, y: i32) -> bool {
        self.carry.is_some()
            || self.press.is_some()
            || self
                .units_at(x, y)
                .is_some_and(|at| self.under(at).is_some())
    }

    /// True while a press that began on the dock lasts.
    pub fn is_held(&self) -> bool {
        self.carry.is_some() || self.press.is_some()
    }

    /// The pointer is at a pixel of the screen; `free` is false while
    /// something above the dock has it.
    pub fn point(&mut self, x: i32, y: i32, free: bool) {
        let (Some(at), Some(look)) = (self.units_at(x, y), self.look) else {
            return;
        };
        let moved = at != self.pointer;
        self.pointer = at;
        if self.carry.is_some() {
            self.pull(&look, at);
            return;
        }
        if let Some(press) = self.press {
            let (dx, dy) = (at.0 - press.from.0, at.1 - press.from.1);
            if dx * dx + dy * dy > CARRY_AFTER * CARRY_AFTER {
                self.grab(&look, press, at);
            }
            return;
        }
        let (across, along) = Self::axes(&look, at);
        let edge = if self.away > 0.5 {
            7.0
        } else {
            EDGE + PAD * 2.0 + self.b + 26.0
        };
        self.at_edge = look.hides && free && across < edge;
        let on = self.under(at).filter(|_| free);
        // The keyboard keeps its sign until the pointer comes to the dock.
        if self.menu.is_some() || (self.keys && (on.is_none() || !moved)) {
            return;
        }
        self.keys = false;
        let hot = on
            .flatten()
            .filter(|key| !matches!(key, ShellDockKeyV1::Rule));
        let aim = on.map(|_| along);
        if (hot, aim) != (self.hot, self.aim) {
            (self.hot, self.aim) = (hot, aim);
            self.stale = true;
        }
    }

    /// The left button went down at a pixel of the screen. True when that is
    /// on the dock.
    pub fn press(&mut self, x: i32, y: i32) -> bool {
        let Some(at) = self.units_at(x, y) else {
            return false;
        };
        let Some(key) = self.under(at) else {
            return false;
        };
        self.keys = false;
        self.pointer = at;
        self.press = Some(Press { key, from: at });
        self.stale = true;
        true
    }

    /// The left button came up.
    pub fn release(&mut self, x: i32, y: i32) -> Vec<ShellDockDoV1> {
        let mut out = Vec::new();
        self.stale = true;
        let press = self.press.take();
        if let Some(carry) = self.carry.take() {
            self.drop_carried(carry, &mut out);
            return out;
        }
        let on = self.units_at(x, y).and_then(|at| self.under(at));
        if let (Some(press), Some(on)) = (press, on)
            && let Some(key) = on.filter(|key| press.key == Some(*key))
            && key != ShellDockKeyV1::Rule
        {
            out.push(ShellDockDoV1::Open(key));
        }
        out
    }

    /// The right button went down.
    pub fn menu_at(&mut self, x: i32, y: i32) -> Option<ShellDockDoV1> {
        let at = self.units_at(x, y)?;
        let key = self.under(at)?;
        self.keys = false;
        self.press = None;
        Some(self.menu_of(key, at))
    }

    fn menu_of(&mut self, key: Option<ShellDockKeyV1>, at: (f32, f32)) -> ShellDockDoV1 {
        let key = key.filter(|key| *key != ShellDockKeyV1::Rule);
        let look = self.look;
        let scale = look.map_or(1.0, |look| look.scale);
        let mut spot = key.and_then(|key| self.spot(key));
        if spot.is_none()
            && let Some(look) = look
        {
            // The dock's own menu stands over the pointer, clear of the glass.
            let (_, along) = Self::axes(&look, at);
            let edge = Self::place(&look, along, 0.0, EDGE + PAD * 2.0 + self.b, 0.0);
            spot = Some(((edge.x * scale) as i32, (edge.y * scale) as i32));
        }
        self.menu = Some(key);
        self.hot = key;
        match key.and_then(|key| self.find(key)).map(Stand::middle) {
            Some(middle) => self.p = middle,
            None => self.aim = None,
        }
        self.stale = true;
        ShellDockDoV1::Menu(key, spot.unwrap_or((0, 0)))
    }

    /// The menu closed.
    pub fn menu_closed(&mut self) {
        if self.menu.take().is_some() {
            self.stale = true;
            if !self.keys {
                (self.aim, self.hot) = (None, None);
            }
        }
    }

    /// Whether the keyboard is on the dock.
    pub fn has_keys(&self) -> bool {
        self.keys
    }

    /// Gives the keyboard to the dock, or takes it back.
    pub fn set_keys(&mut self, on: bool) {
        if self.keys == on {
            return;
        }
        self.keys = on;
        self.stale = true;
        if on {
            let key = self.stands.iter().find(|s| !s.gone && !s.is_rule());
            self.hot = key.map(|s| s.item.key);
            self.aim = key.map(Stand::middle);
        } else {
            (self.aim, self.hot) = (None, None);
        }
    }

    pub fn key(&mut self, key: ShellDockMoveV1) -> Option<ShellDockDoV1> {
        if !self.keys {
            return None;
        }
        let signs: Vec<(ShellDockKeyV1, f32)> = self
            .stands
            .iter()
            .filter(|s| !s.gone && !s.is_rule())
            .map(|s| (s.item.key, s.middle()))
            .collect();
        let at = signs.iter().position(|(key, _)| Some(*key) == self.hot);
        match key {
            ShellDockMoveV1::Next | ShellDockMoveV1::Back => {
                let count = signs.len();
                if count == 0 {
                    return None;
                }
                let to = match (at, key) {
                    (None, _) => 0,
                    (Some(at), ShellDockMoveV1::Next) => (at + 1) % count,
                    (Some(at), _) => (at + count - 1) % count,
                };
                self.hot = Some(signs[to].0);
                self.aim = Some(signs[to].1);
                self.stale = true;
                None
            }
            ShellDockMoveV1::Open => self.hot.map(ShellDockDoV1::Open),
            ShellDockMoveV1::Menu => {
                let (key, middle) = signs[at?];
                Some(self.menu_of(Some(key), (middle, middle)))
            }
        }
    }

    /// A press that went far enough takes what it is on along.
    fn grab(&mut self, look: &ShellDockLookV1, press: Press, at: (f32, f32)) {
        match press.key {
            Some(ShellDockKeyV1::Rule) => {
                let (from, _) = Self::axes(look, press.from);
                self.carry = Some(Carry::Rule {
                    from,
                    size: f32::from(look.size),
                    now: f32::from(look.size),
                });
            }
            Some(key) if key.is_kept() => {
                self.carry = Some(Carry::Sign {
                    key,
                    at,
                    inside: true,
                    off: false,
                });
            }
            _ => return,
        }
        self.press = None;
        (self.aim, self.hot) = (None, None);
        self.pull(look, at);
    }

    /// What is carried follows the pointer.
    fn pull(&mut self, look: &ShellDockLookV1, to: (f32, f32)) {
        self.stale = true;
        let (across, along) = Self::axes(look, to);
        let top = EDGE + PAD * 2.0 + self.b;
        match &mut self.carry {
            Some(Carry::Rule { from, size, now }) => {
                let most = f32::from(*SHELL_DOCK_SIZES.end());
                let least = f32::from(*SHELL_DOCK_SIZES.start());
                *now = (*size + (across - *from) * 0.6).clamp(least, most);
            }
            Some(Carry::Sign {
                key,
                at,
                inside,
                off,
            }) => {
                *at = to;
                *inside = across < top + KEEPS;
                *off = across > top + LETS_GO;
                let (key, inside) = (*key, *inside);
                if inside {
                    self.move_to(key, along);
                }
            }
            None => {}
        }
    }

    /// Gives the carried sign the place it is over, among the kept ones.
    fn move_to(&mut self, key: ShellDockKeyV1, along: f32) {
        let Some(from) = self.stands.iter().position(|s| s.item.key == key) else {
            return;
        };
        let end = self
            .stands
            .iter()
            .position(Stand::is_rule)
            .unwrap_or(self.stands.len());
        let to = self
            .stands
            .iter()
            .take(end)
            .filter(|s| s.item.key != key && along > s.middle())
            .count();
        if from != to {
            let mut next = core::mem::take(&mut self.stands);
            let stand = next.remove(from);
            next.insert(to.min(next.len()), stand);
            self.arrange(next);
        }
    }

    fn kept_order(&self) -> Vec<ShellDockKeyV1> {
        self.stands
            .iter()
            .filter(|s| !s.gone && s.item.key.is_kept())
            .map(|s| s.item.key)
            .collect()
    }

    fn drop_carried(&mut self, carry: Carry, out: &mut Vec<ShellDockDoV1>) {
        let scale = self.look.map_or(1.0, |look| look.scale);
        match carry {
            Carry::Rule { now, .. } => {
                out.push(ShellDockDoV1::Size(libm::roundf(now) as u8));
            }
            Carry::Sign {
                key,
                at,
                inside,
                off,
            } => {
                if inside {
                    out.push(ShellDockDoV1::Order(key, self.kept_order()));
                } else if off {
                    if self.look.is_some_and(|look| look.motion)
                        && let Some(stand) = self.find(key)
                    {
                        let puff = Puff {
                            at,
                            side: self.b * 1.12,
                            tone: stand.item.face.tone(),
                            from_ms: self.last_ms,
                        };
                        self.puffs.push(puff);
                    }
                    out.push(ShellDockDoV1::Off(
                        key,
                        ((at.0 * scale) as i32, (at.1 * scale) as i32),
                    ));
                }
                // It goes on from where it was let go.
                let axis = self
                    .look
                    .map_or(0.0, |look| Self::axes(&look, (at.0, at.1)).1);
                if let Some(stand) = self.stands.iter_mut().find(|s| s.item.key == key)
                    && inside
                {
                    stand.off = axis - stand.len / 2.0 - stand.rest;
                }
            }
        }
        if let Some(items) = self.later.take() {
            self.set_items(items);
        }
    }

    /// The program behind a sign is on its way: the sign leaps until it is
    /// there.
    pub fn leaps(&mut self, key: ShellDockKeyV1, now_ms: u64) {
        if self.look.is_some_and(|look| look.motion)
            && let Some(stand) = self.stands.iter_mut().find(|s| s.item.key == key)
            && stand.leap.is_none()
        {
            stand.leap = Some(Leap {
                from_ms: now_ms,
                ends_after: None,
            });
            self.stale = true;
        }
    }

    /// The program is there, or will not come: the leap ends on the ground.
    pub fn landed(&mut self, key: ShellDockKeyV1, now_ms: u64) {
        if let Some(stand) = self.stands.iter_mut().find(|s| s.item.key == key)
            && let Some(leap) = &mut stand.leap
            && leap.ends_after.is_none()
        {
            leap.ends_after = Some(now_ms.saturating_sub(leap.from_ms) / LEAP_MS);
        }
    }

    pub fn is_leaping(&self, key: ShellDockKeyV1) -> bool {
        self.find(key)
            .is_some_and(|s| s.leap.is_some_and(|leap| leap.ends_after.is_none()))
    }

    /// One step of the clock. True while something is still on its way, and
    /// the next step has to come soon.
    pub fn step(&mut self, now_ms: u64) -> bool {
        let Some(look) = self.look else {
            return false;
        };
        let dt = (now_ms.saturating_sub(self.last_ms) as f32 / 1000.0).min(0.05);
        self.last_ms = now_ms;
        let mut moves = false;
        let mut go = |v: f32, to: f32, rate: f32| {
            let next = if look.motion {
                near(v, to, rate, dt)
            } else {
                to
            };
            moves |= next != to;
            next
        };
        let size = match self.carry {
            Some(Carry::Rule { now, .. }) => now.min(self.fitting_for(now)),
            _ => self.fitting(),
        };
        self.b = go(self.b, size, 18.0);
        let held = self.menu.flatten();
        let grows = look.grow > 100 && self.carry.is_none();
        let on = grows && (self.aim.is_some() || held.is_some());
        self.m = go(
            self.m,
            if on { 1.0 } else { 0.0 },
            if on { FAST } else { 11.0 },
        );
        if let Some(aim) = self.aim
            && held.is_none()
        {
            // The keyboard's sign is where it stands, whatever came or went.
            let aim = match self.hot.filter(|_| self.keys) {
                Some(hot) => self
                    .stands
                    .iter()
                    .find(|s| s.item.key == hot)
                    .map_or(aim, Stand::middle),
                None => aim,
            };
            self.p = if self.keys && self.m > 0.05 {
                go(self.p, aim, 24.0)
            } else {
                aim
            };
        }
        let hides = look.hides
            && !self.at_edge
            && !self.keys
            && self.menu.is_none()
            && self.carry.is_none()
            && self.press.is_none()
            && self.aim.is_none();
        self.away = go(self.away, if hides { 1.0 } else { 0.0 }, 13.0);

        // What stands where on the axis at rest.
        let carried = match self.carry {
            Some(Carry::Sign { key, inside, .. }) => Some((key, inside)),
            _ => None,
        };
        let small = if look.flat() {
            SMALL_W
        } else {
            SMALL_W_AT_SIDE
        };
        let mut long = 0.0;
        for stand in &mut self.stands {
            let out = stand.gone || carried == Some((stand.item.key, false));
            stand.there = go(stand.there, if out { 0.0 } else { 1.0 }, 16.0);
            stand.off = go(stand.off, 0.0, FAST);
            stand.n = long;
            let whole = if stand.is_rule() {
                RULE_W
            } else {
                self.b
                    * if stand.item.key.is_small() {
                        small
                    } else {
                        1.0
                    }
                    + GAP
            };
            stand.len = stand.there * whole;
            long += stand.len;
        }
        self.stands.retain(|s| !(s.gone && s.there == 0.0));

        // The axis, stretched around the pointer.
        let (from, to) = self.span(&look);
        let start = (from + to) / 2.0 - long / 2.0;
        let grow = 1.0 + (f32::from(look.grow.max(100)) / 100.0 - 1.0) * self.m;
        let reach = (self.b + GAP) * REACH;
        let p = self.p;
        let map = |x: f32| {
            let u = x - p;
            let q = u.clamp(-reach, reach);
            let pi = core::f32::consts::PI;
            p + u + (grow - 1.0) / 2.0 * (q + reach / pi * libm::sinf(pi * q / reach))
        };
        let low = EDGE - self.away * (self.b + PAD * 2.0 + EDGE + 14.0);
        let (b, hot, menu) = (self.b, self.hot, self.menu);
        for stand in &mut self.stands {
            stand.rest = start + stand.n + stand.off;
            let (x0, x1) = (map(stand.rest), map(stand.rest + stand.len));
            let k = if stand.len > 0.5 {
                (x1 - x0) / stand.len
            } else {
                0.0
            };
            stand.up = 0.0;
            if let Some(leap) = stand.leap {
                let passed = now_ms.saturating_sub(leap.from_ms);
                let n = passed / LEAP_MS;
                if leap.ends_after.is_some_and(|last| n > last) || passed > LEAP_MOST_MS {
                    stand.leap = None;
                } else {
                    let t = (passed % LEAP_MS) as f32 / LEAP_MS as f32;
                    stand.up = 4.0 * t * (1.0 - t) * b * LEAP_H;
                }
                moves = true;
            }
            let key = stand.item.key;
            if stand.is_rule() {
                stand.at = Self::place(&look, x0, x1 - x0, low + PAD, b);
            } else {
                let share = if key.is_small() && look.flat() {
                    SMALL_H
                } else {
                    1.0
                };
                let fill = if stand.len > 0.5 {
                    (x1 - x0) * (stand.len - GAP * stand.there).max(0.0) / stand.len
                } else {
                    0.0
                };
                let middle = (x0 + x1) / 2.0;
                stand.at = Self::place(
                    &look,
                    middle - fill / 2.0,
                    fill,
                    low + PAD + stand.up,
                    b * k * share,
                );
            }
            let wide = match (stand.item.runs, stand.item.front) {
                (false, _) => 0.0,
                (true, false) => 4.5,
                (true, true) => 17.0,
            };
            stand.line = {
                let next = if look.motion {
                    near(stand.line, wide, 20.0, dt)
                } else {
                    wide
                };
                moves |= next != wide;
                next
            };
            let on = hot == Some(key) || menu == Some(Some(key));
            moves |= stand.stir(on, dt, look.motion);
        }
        let (a0, a1) = (
            map(start) - PAD + GAP / 2.0,
            map(start + long) + PAD - GAP / 2.0,
        );
        self.glass = Self::place(&look, a0, a1 - a0, low, b + PAD * 2.0);
        moves |= self.step_name(&look, dt);
        moves |= self.carry.is_some();
        // The step after its last grain went out is one more, without it.
        moves |= !self.puffs.is_empty();
        self.puffs
            .retain(|puff| now_ms.saturating_sub(puff.from_ms) < PUFF_MS);
        if moves {
            self.stale = true;
        }
        moves
    }

    /// `fitting`, had `size` been set.
    fn fitting_for(&mut self, size: f32) -> f32 {
        let Some(look) = self.look else {
            return size;
        };
        self.look = Some(ShellDockLookV1 {
            size: size as u8,
            ..look
        });
        let fits = self.fitting();
        self.look = Some(look);
        if fits + 0.5 < libm::floorf(size) {
            fits
        } else {
            size
        }
    }

    /// The name goes to the sign that is pointed at.
    fn step_name(&mut self, look: &ShellDockLookV1, dt: f32) -> bool {
        let letting_go = matches!(self.carry, Some(Carry::Sign { off: true, .. }));
        let who = match self.carry {
            Some(Carry::Sign { key, off: true, .. }) => Some(key),
            Some(_) => None,
            None if self.menu.is_some() => None,
            None => self.hot,
        };
        let mut moves = false;
        let mut go = |v: f32, to: f32, rate: f32| {
            let next = if look.motion {
                near(v, to, rate, dt)
            } else {
                to
            };
            moves |= next != to;
            next
        };
        let stand = who.and_then(|key| {
            self.stands
                .iter()
                .find(|s| s.item.key == key && !s.is_rule() && !s.gone)
        });
        if let Some(stand) = stand {
            let (text, note) = if letting_go {
                ("放すと外れます", "")
            } else {
                (stand.item.name.as_str(), stand.item.note.as_str())
            };
            let name = &mut self.name;
            if name.text != text || name.note != note || name.words.w == 0 {
                (name.text, name.note) = (String::from(text), String::from(note));
                (name.words, name.w) = words(text, note);
            }
            let at = match self.carry {
                Some(Carry::Sign { at, .. }) => {
                    Place::new(at.0 - self.b / 2.0, at.1 - self.b / 2.0, self.b, self.b)
                }
                _ => stand.at,
            };
            let (w, h) = look.units();
            let (x, y) = match look.place {
                ShellDockPlaceV1::Bottom => {
                    (at.x + at.w / 2.0 - name.w / 2.0, at.y - NAME_H - NAME_AWAY)
                }
                ShellDockPlaceV1::Left => (at.x + at.w + 12.0, at.y + (at.h - NAME_H) / 2.0),
                ShellDockPlaceV1::Right => (at.x - name.w - 12.0, at.y + (at.h - NAME_H) / 2.0),
            };
            let x = x.clamp(6.0, (w - name.w - 6.0).max(6.0));
            let y = y.clamp(6.0, (h - NAME_H - 6.0).max(6.0));
            if name.shown < 0.05 {
                (name.x, name.y) = (x, y);
            }
            name.x = go(name.x, x, 30.0);
            name.y = go(name.y, y, 34.0);
            name.shown = go(name.shown, 1.0, 24.0);
        } else {
            self.name.shown = go(self.name.shown, 0.0, 20.0);
        }
        moves
    }

    /// Whether the image is an older one than the dock.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// The dock's image and the pixel of the screen its top left is at.
    /// `None` while there is nothing to see.
    pub fn image(&mut self) -> Option<(Image, (i32, i32))> {
        self.stale = false;
        let look = self.look?;
        let hidden = self.stands.is_empty() || self.away >= 1.0;
        if hidden && self.carry.is_none() && self.puffs.is_empty() {
            return None;
        }
        let k = look.scale;
        // Everything that is drawn, with the room its shadow takes.
        let mut all = self.glass.grown(AROUND);
        let mut join = |at: Place| {
            let (x1, y1) = (
                (all.x + all.w).max(at.x + at.w),
                (all.y + all.h).max(at.y + at.h),
            );
            all.x = all.x.min(at.x);
            all.y = all.y.min(at.y);
            (all.w, all.h) = (x1 - all.x, y1 - all.y);
        };
        for stand in self.stands.iter().filter(|s| s.there > 0.0) {
            join(stand.at.grown(stand.at.w * MARGIN));
        }
        if self.name.shown > 0.0 {
            join(Place::new(self.name.x, self.name.y, self.name.w, NAME_H).grown(14.0));
        }
        if let Some(Carry::Sign { at, .. }) = self.carry {
            join(Place::new(at.0, at.1, 0.0, 0.0).grown(self.b * 0.9));
        }
        for puff in &self.puffs {
            join(Place::new(puff.at.0, puff.at.1, 0.0, 0.0).grown(puff.side * 1.7));
        }
        // In steps, so that a sign that grows does not ask for an image of
        // another size at every frame.
        let step = 32;
        let down = |v: f32| (libm::floorf(v * k) as i32).div_euclid(step) * step;
        let up = |v: f32| -(-(libm::ceilf(v * k) as i32)).div_euclid(step) * step;
        let x0 = down(all.x).max(0);
        let y0 = down(all.y).max(0);
        let x1 = up(all.x + all.w).min(look.screen.0);
        let y1 = up(all.y + all.h).min(look.screen.1);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let mut out = Image::new((x1 - x0) as usize, (y1 - y0) as usize);
        let on = |at: Place| {
            Place::new(
                at.x * k - x0 as f32,
                at.y * k - y0 as f32,
                at.w * k,
                at.h * k,
            )
        };
        let light = (
            self.pointer.0 * k - x0 as f32,
            self.pointer.1 * k - y0 as f32,
        );
        let lit = if self.keys { 0.0 } else { self.m };
        self.paint_glass(&look, &mut out, on(self.glass), light, lit);
        let carried = match self.carry {
            Some(Carry::Sign { key, .. }) => Some(key),
            _ => None,
        };
        let lines = self.glass;
        for stand in &self.stands {
            if stand.is_rule() {
                let at = on(stand.at);
                let strength = (if look.contrast { 0.7 } else { 0.18 }) * stand.there;
                let line = if look.flat() {
                    Place::new(
                        at.x + at.w / 2.0 - k / 2.0,
                        at.y + at.h * 0.14,
                        k,
                        at.h * 0.72,
                    )
                } else {
                    Place::new(
                        at.x + at.w * 0.14,
                        at.y + at.h / 2.0 - k / 2.0,
                        at.w * 0.72,
                        k,
                    )
                };
                out.round(line, k / 2.0, |_| ([255; 3], strength));
            } else if stand.line > 0.2 && carried != Some(stand.item.key) {
                // The light of what runs, under it on the glass.
                let long = stand.line;
                let thick = long.min(3.2);
                let at = if look.flat() {
                    Place::new(
                        stand.at.x + stand.at.w / 2.0 - long / 2.0,
                        lines.y + lines.h - 2.4 - thick,
                        long,
                        thick,
                    )
                } else {
                    let x = if look.place == ShellDockPlaceV1::Left {
                        lines.x + 2.4
                    } else {
                        lines.x + lines.w - 2.4 - thick
                    };
                    Place::new(x, stand.at.y + stand.at.h / 2.0 - long / 2.0, thick, long)
                };
                let color = mix([255; 3], stand.item.face.tone(), 0.55);
                let seen = (long / 4.0).min(1.0) * stand.there;
                let place = on(at);
                let reach = (long.max(thick) * 0.5 + 6.0) * k;
                out.glow_inside(
                    on(lines),
                    (self.b * ROUND + PAD) * k,
                    (place.x + place.w / 2.0, place.y + place.h / 2.0),
                    (reach, reach),
                    color,
                    0.3 * seen,
                );
                out.round(place, thick * k / 2.0, |_| (color, seen));
            }
        }
        let most = f32::from(look.grow.max(100)) / 100.0;
        let rest_side = libm::roundf(self.b * k).max(1.0) as u32;
        let held = self.menu.flatten();
        let still = self.b == self.fitting() && self.carry.is_none();
        let how = |seen: f32, lit: f32| Shown {
            rest_side,
            most,
            still,
            seen,
            lit,
        };
        // What is pointed at stands in front of its neighbors.
        for front in [false, true] {
            for stand in &mut self.stands {
                let key = stand.item.key;
                let hot = self.hot == Some(key) || held == Some(key);
                if stand.is_rule() || carried == Some(key) || hot != front {
                    continue;
                }
                let seen = (stand.there * 1.6 - 0.4).clamp(0.0, 1.0);
                if seen <= 0.0 || stand.at.w < 0.5 {
                    continue;
                }
                let at = on(stand.at);
                let pressed = self
                    .press
                    .is_some_and(|press| press.key == Some(key) && hot);
                let dim = if pressed { 0.7 } else { 1.0 };
                paint_stand(&look, &mut out, stand, at, how(seen, dim));
                let round = at.w.min(at.h) * ROUND;
                if lit > 0.0 && look.blocks && !key.is_small() {
                    out.edge_light(at, round, 1.3 * k, light, 70.0 * k, lit * 0.75 * seen);
                }
                if self.keys && hot && held.is_none() {
                    out.outline(at.grown(3.0 * k), round + 3.0 * k, 2.0 * k, [255; 3], 0.92);
                }
                if stand.item.count > 0 {
                    paint_count(&mut out, at, stand.item.count, k, seen);
                }
            }
        }
        if let Some(Carry::Sign { key, at, off, .. }) = self.carry
            && let Some(stand) = self.stands.iter_mut().find(|s| s.item.key == key)
        {
            let side = self.b * 1.12;
            let at = on(Place::new(at.0 - side / 2.0, at.1 - side / 2.0, side, side));
            let seen = if off { 0.78 } else { 1.0 };
            let how = Shown {
                still: false,
                ..how(seen, 1.0)
            };
            paint_stand(&look, &mut out, stand, at, how);
        }
        for puff in &self.puffs {
            paint_puff(
                &mut out,
                puff,
                self.last_ms,
                |x, y| (x * k - x0 as f32, y * k - y0 as f32),
                k,
            );
        }
        if self.name.shown > 0.0 {
            self.paint_name(&look, &mut out, on);
        }
        Some((out, (x0, y0)))
    }

    fn paint_glass(
        &self,
        look: &ShellDockLookV1,
        out: &mut Image,
        at: Place,
        light: (f32, f32),
        lit: f32,
    ) {
        let k = look.scale;
        let round = (self.b * ROUND + PAD) * k;
        out.shadow(at, round, (0.0, 10.0 * k), 24.0 * k, 0.42);
        out.shadow(at, round, (0.0, 2.0 * k), 6.0 * k, 0.3);
        if look.contrast {
            out.round(at, round, |_| ([8, 8, 10], 1.0));
            out.outline(at, round, k.max(1.0), [255; 3], 0.9);
            return;
        }
        // The compositor cannot blur what lies behind: the glass is dark
        // enough for the signs to be read over anything.
        out.round(at, round, |t| {
            (mix([0x2A, 0x2A, 0x30], [0x18, 0x18, 0x1C], t), 0.84)
        });
        out.outline(at, round, k.max(1.0), [255; 3], 0.08);
        out.top_light(at, round, k.max(1.0), 0.2);
        out.edge_light(at, round, 1.3 * k, light, 150.0 * k, lit * 0.6);
    }

    fn paint_name(&self, look: &ShellDockLookV1, out: &mut Image, on: impl Fn(Place) -> Place) {
        let (k, name) = (look.scale, &self.name);
        let seen = name.shown;
        // It comes from a little below.
        let rise = (1.0 - seen) * 4.0;
        let (dx, dy) = match look.place {
            ShellDockPlaceV1::Bottom => (0.0, rise),
            ShellDockPlaceV1::Left => (-rise, 0.0),
            ShellDockPlaceV1::Right => (rise, 0.0),
        };
        let mut at = on(Place::new(name.x + dx, name.y + dy, name.w, NAME_H));
        (at.x, at.y) = (libm::roundf(at.x), libm::roundf(at.y));
        let round = NAME_R * k;
        out.shadow(at, round, (0.0, 4.0 * k), 9.0 * k, 0.4 * seen);
        // The point that says whose name it is.
        if look.flat()
            && let Some(stand) = self.hot.and_then(|key| self.find(key))
            && self.carry.is_none()
        {
            let sign = on(stand.at);
            let x = (sign.x + sign.w / 2.0).clamp(at.x + round, at.x + at.w - round);
            for row in 0..(5.0 * k) as i32 {
                let half = 5.0 * k - row as f32;
                let line = Place::new(x - half, at.y + at.h + row as f32, half * 2.0, 1.0);
                out.round(line, 0.0, |_| (PLATE, seen));
            }
        }
        // The plate and the words on it are one picture: they fade as one.
        out.image(&name.words, at.x as i32, at.y as i32, seen);
    }
}

/// The width and the height of something at rest, in sides of a sign.
fn shape_of(look: &ShellDockLookV1, key: ShellDockKeyV1) -> (f32, f32) {
    match (key.is_small(), look.flat()) {
        (true, true) => (SMALL_W, SMALL_H),
        (true, false) => (1.0, SMALL_W_AT_SIDE),
        _ => (1.0, 1.0),
    }
}

/// How what stands on the dock is shown now.
#[derive(Clone, Copy)]
struct Shown {
    /// The side of a sign at rest, in pixels.
    rest_side: u32,
    /// How much larger one gets.
    most: f32,
    /// The dock has the size it stays at.
    still: bool,
    /// How much of it is there, and how lit: a pressed one is darker.
    seen: f32,
    lit: f32,
}

/// Lays one sign down at `at` (pixels of `out`): from its kept picture, or
/// anew while its parts move.
fn paint_stand(look: &ShellDockLookV1, out: &mut Image, stand: &mut Stand, at: Place, how: Shown) {
    let shape = shape_of(look, stand.item.key);
    // Its place is narrower than it is while it comes or goes: all of it is
    // shown then, smaller, in the middle.
    let side = (at.w / shape.0).min(at.h / shape.1);
    let (w, h) = (side * shape.0, side * shape.1);
    let at = Place::new(at.x + (at.w - w) / 2.0, at.y + (at.h - h) / 2.0, w, h);
    let rest_side = how.rest_side as f32;
    let paint = |side: f32, parts: &[(f32, f32); SIGN_MAX_PARTS]| {
        let block = (
            libm::roundf(side * shape.0).max(1.0),
            libm::roundf(side * shape.1).max(1.0),
        );
        let margin = libm::ceilf(side * MARGIN);
        let mut image = Image::new(
            (block.0 + margin * 2.0) as usize,
            (block.1 + margin * 2.0) as usize,
        );
        let unit = side / rest_side * look.scale;
        let own = Place::new(margin, margin, block.0, block.1);
        paint_face(look, &mut image, &stand.item.face, own, unit, parts);
        Kept {
            block: (block.0 as u32, block.1 as u32),
            margin,
            image,
        }
    };
    if stand.is_stirred() && how.seen >= 1.0 {
        if how.lit >= 1.0 {
            let unit = side / rest_side * look.scale;
            paint_face(look, out, &stand.item.face, at, unit, &stand.parts);
        } else {
            lay(out, &paint(side, &stand.parts), at, false, how);
        }
        return;
    }
    // At rest it stands on whole pixels, as sharp as it was drawn.
    let rest = how.still && libm::fabsf(side - rest_side) < 0.6;
    let want = if rest {
        rest_side
    } else {
        libm::roundf(rest_side * how.most.max(1.12))
    };
    let block = (
        libm::roundf(want * shape.0).max(1.0) as u32,
        libm::roundf(want * shape.1).max(1.0) as u32,
    );
    let kept = if rest { &stand.small } else { &stand.large };
    if !kept.as_ref().is_some_and(|kept| kept.block == block) {
        let new = Some(paint(want, &[(0.0, 0.0); SIGN_MAX_PARTS]));
        if rest {
            stand.small = new;
        } else {
            stand.large = new;
        }
    }
    let kept = if rest { &stand.small } else { &stand.large };
    if let Some(kept) = kept {
        lay(out, kept, at, rest, how);
    }
}

/// Lays a kept picture down with its block on `at`; on whole pixels and in
/// its own size when it is `sharp`.
fn lay(out: &mut Image, kept: &Kept, at: Place, sharp: bool, how: Shown) {
    let (w, h) = (kept.image.w as f32, kept.image.h as f32);
    let shown = if sharp {
        let x = libm::roundf(at.x + (at.w - kept.block.0 as f32) / 2.0);
        let y = libm::roundf(at.y + (at.h - kept.block.1 as f32) / 2.0);
        Place::new(x - kept.margin, y - kept.margin, w, h)
    } else {
        let (sx, sy) = (at.w / kept.block.0 as f32, at.h / kept.block.1 as f32);
        Place::new(
            at.x - kept.margin * sx,
            at.y - kept.margin * sy,
            w * sx,
            h * sy,
        )
    };
    out.image_lit(&kept.image, shown, how.seen, how.lit);
}

/// Paints a face on the block `at`; `unit` is the pixels to a unit of a sign
/// at rest, larger as the sign is.
fn paint_face(
    look: &ShellDockLookV1,
    out: &mut Image,
    face: &ShellDockFaceV1,
    at: Place,
    unit: f32,
    parts: &[(f32, f32); SIGN_MAX_PARTS],
) {
    let round = at.w.min(at.h) * ROUND;
    match face {
        ShellDockFaceV1::Rule => {}
        ShellDockFaceV1::Sign(sign) => {
            let share = if look.blocks {
                out.plate(at, sign.tone, unit);
                SIGN_SHARE
            } else {
                1.0
            };
            if look.contrast {
                out.outline(at, round, unit.max(1.0), [255; 3], 0.55);
            }
            let side = at.w * share;
            let moved: [f32; SIGN_MAX_PARTS] = core::array::from_fn(|i| parts[i].0);
            let (x, y) = (at.x + (at.w - side) / 2.0, at.y + (at.h - side) / 2.0);
            sign.paint(out, x, y, side, &moved);
        }
        ShellDockFaceV1::Picture(picture, tone) => {
            out.plate(at, *tone, unit);
            out.image_round(picture, at, round);
        }
        ShellDockFaceV1::Window(picture, of) => {
            // The whole window, as large as the place has room for.
            let share = (at.w / picture.w.max(1) as f32).min(at.h / picture.h.max(1) as f32);
            let (w, h) = (picture.w as f32 * share, picture.h as f32 * share);
            let own = Place::new(at.x + (at.w - w) / 2.0, at.y + (at.h - h) / 2.0, w, h);
            let round = 5.0 * unit;
            out.shadow(own, round, (0.0, 3.0 * unit), 7.0 * unit, 0.5);
            out.image_round(picture, own, round);
            out.outline(own, round, unit.max(1.0), [255; 3], 0.22);
            if let Some(of) = of {
                let side = at.h.min(at.w) * 0.46;
                let corner = Place::new(
                    (own.x + own.w - side * 0.72).min(at.x + at.w - side * 0.94),
                    (own.y + own.h - side * 0.72).min(at.y + at.h - side * 0.94),
                    side,
                    side,
                );
                paint_face(
                    look,
                    out,
                    of,
                    corner,
                    unit * 0.5,
                    &[(0.0, 0.0); SIGN_MAX_PARTS],
                );
            }
        }
    }
}

/// The sign of a program away from the dock, on its block, at `at` (pixels of
/// `out`): before an entry of the search, or on a card of the bar.
pub(super) fn paint_sign(out: &mut Image, face: &ShellDockFaceV1, at: Place, contrast: bool) {
    let look = ShellDockLookV1 {
        size: 0,
        grow: 0,
        place: ShellDockPlaceV1::Bottom,
        hides: false,
        blocks: true,
        motion: false,
        contrast,
        screen: (0, 0),
        scale: 1.0,
        bar: 0.0,
    };
    // As fine as on a dock of the usual size.
    let unit = at.w.min(at.h) / 52.0;
    paint_face(&look, out, face, at, unit, &[(0.0, 0.0); SIGN_MAX_PARTS]);
}

/// The grains of a sign that was let go of: they fly apart, rise a little
/// and go out.
fn paint_puff(
    out: &mut Image,
    puff: &Puff,
    now_ms: u64,
    on: impl Fn(f32, f32) -> (f32, f32),
    k: f32,
) {
    let t = now_ms.saturating_sub(puff.from_ms) as f32 / PUFF_MS as f32;
    if t >= 1.0 {
        return;
    }
    let left = 1.0 - t;
    let gone = 1.0 - left * left * left;
    for grain in 0..PUFF_GRAINS {
        // A share of its own for each, the same at every step.
        let own = (grain.wrapping_mul(2_654_435_761) >> 20) as f32 / 4096.0;
        let turn = grain as f32 * 2.399_963;
        let from = libm::sqrtf((grain as f32 + 0.5) / PUFF_GRAINS as f32) * 0.5;
        let far = puff.side * (from + (0.18 + 0.72 * own) * gone);
        let (x, y) = on(
            puff.at.0 + libm::cosf(turn) * far,
            puff.at.1 + libm::sinf(turn) * far - 9.0 * t * own,
        );
        let color = mix(puff.tone, [255; 3], 0.25 + 0.6 * own);
        let size = (1.0 + 1.2 * own) * (0.45 + 0.55 * left);
        // The small ones go out first.
        let seen = (left * (1.25 + own) - 0.3).clamp(0.0, 1.0) * 0.95;
        out.disc(x, y, size * k, color, seen);
    }
}

/// The number at a sign's corner.
fn paint_count(out: &mut Image, at: Place, count: u8, k: f32, seen: f32) {
    let text = if count > 99 {
        String::from("99+")
    } else {
        super::alloc::format!("{count}")
    };
    let words = carry::image(30, 16, badge_theme(), 255, |surface| {
        let th = surface.th;
        let style = th.text(11, [0x12, 0x12, 0x14]);
        let wide = paint::measure(&text, style);
        let _ = paint::text(
            surface,
            (30 - wide) / 2,
            th.text_top(8, 11),
            style,
            &text,
            30,
        );
    });
    let wide = 17.0 + 6.0 * (text.len().saturating_sub(1)) as f32;
    let pill = Place::new(
        at.x + at.w - wide * k * 0.72,
        at.y - 17.0 * k * 0.28,
        wide * k,
        17.0 * k,
    );
    out.shadow(pill, 8.5 * k, (0.0, 1.0 * k), 3.0 * k, 0.4 * seen);
    out.round(pill, 8.5 * k, |_| ([0xF4, 0xF4, 0xF6], seen));
    out.image(
        &Image {
            w: words.w.max(0) as usize,
            h: words.h.max(0) as usize,
            px: words.px,
        },
        libm::roundf(pill.x + pill.w / 2.0 - words.w as f32 / 2.0) as i32,
        libm::roundf(pill.y + pill.h / 2.0 - words.h as f32 / 2.0) as i32,
        seen,
    );
}

/// The dock looks the same in every theme; only its letters follow none.
fn badge_theme() -> ShellThemeV1 {
    ShellThemeV1::MIDNIGHT
}

/// The plate of a name with its words, dark on it, and its width in units.
fn words(text: &str, note: &str) -> (Image, f32) {
    let th = badge_theme().at_desk();
    let own = th.text(13, [0x12, 0x12, 0x14]);
    let second = th.text(12, [0x6D, 0x6D, 0x76]);
    let gap = if note.is_empty() { 0 } else { 8 };
    let first_w = paint::measure(text, own).min(320);
    let note_w = if note.is_empty() {
        0
    } else {
        paint::measure(note, second).min(200)
    };
    let w = first_w + gap + note_w + 24;
    let h = NAME_H as i32;
    let image = carry::image(w, h, th, 255, |surface| {
        let _ = paint::text(surface, 12, th.text_top(h / 2, 13), own, text, first_w + 2);
        if !note.is_empty() {
            let _ = paint::text(
                surface,
                12 + first_w + gap,
                th.text_top(h / 2, 12),
                second,
                note,
                note_w + 2,
            );
        }
    });
    let letters = Image {
        w: image.w.max(0) as usize,
        h: image.h.max(0) as usize,
        px: image.px,
    };
    let mut plate = Image::new(letters.w, letters.h);
    let round = NAME_R * plate.h as f32 / NAME_H;
    let all = Place::new(0.0, 0.0, plate.w as f32, plate.h as f32);
    plate.round(all, round, |_| (PLATE, 1.0));
    plate.image(&letters, 0, 0, 1.0);
    (plate, w as f32)
}
