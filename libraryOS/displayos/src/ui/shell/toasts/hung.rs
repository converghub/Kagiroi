//! The cards of the notices on a desk. They hang under the top bar at the
//! right edge of the screen, on the glass that the cards of the bar stand
//! on, and a ring around a card's sign runs out as its time does.
//!
//! A card slides in from the edge and leaves upwards, to the sign in the
//! bar that keeps the messages. Older ones wait behind the newest, only
//! their feet to be seen; while the pointer is on the cards all of them lie
//! below each other, each to be read whole.
//!
//! Which cards there are, how long each still has and what the pointer is on
//! is `ShellToastsV1`'s, as at the bench. Here is where they are on the way
//! to where they belong: whatever changes, a card goes on from where it is.

extern crate alloc;

use super::super::glass::{self, Glass, Look, Stand};
use super::super::layout::{SHELL_TOP_BAR_H, ShellRect};
use super::super::motion;
use super::super::notices::{self, ShellNoticeKindV1, ShellNoticeOpenV1, ShellNoticeV1};
use super::super::paint::{self, Rgb, Surface};
use super::super::pixels::{Image, Place};
use super::super::scale::{shell_scale, to_px};
use super::super::theme::ShellThemeV1;
use super::super::widgets::{self, ButtonLevel, Icon, Touch};
use super::{
    ButtonOf, KEPT, SHELL_TOASTS_SHOWN, ShellToastHitV1, ShellToastV1, ShellToastsV1, ellipsized,
    wrapped,
};
use alloc::vec::Vec;

/// How wide a card is: as the cards of the bar.
const W: i32 = 344;
/// From the edge of the screen to the cards.
pub const SHELL_HUNG_EDGE: i32 = 10;
const EDGE: i32 = SHELL_HUNG_EDGE;
/// Gap below the desktop bar. A tiled client can draw its own title bar:
/// allow for the shelf's 40-unit GTK header and its border and focus marks.
const BELOW_BAR: i32 = 6;
const CLIENT_HEADER: i32 = 48;
const PAD: i32 = 14;
/// Across the sign with its ring, and from the card's edge to the words.
const SIGN: i32 = 36;
const WORDS_X: i32 = PAD + SIGN + 12;
/// The words: what is told first, and what is added to it.
const FIRST: (u16, i32) = (13, 19);
const MORE: (u16, i32) = (12, 18);
const BUTTON_H: i32 = 28;
const BUTTON_GAP: i32 = 8;
/// Between two cards that lie below each other.
const GAP: i32 = 8;
/// How far the foot of a card shows under the one before it, and how much
/// narrower it is on each side.
const STEP_Y: f32 = 9.0;
const STEP_INSET: f32 = 11.0;
/// How strong the first, the second and the third are to be seen.
const BEHIND: [f32; SHELL_TOASTS_SHOWN] = [1.0, 0.82, 0.55];
/// How far up a card goes as it leaves.
const LEAVES_UP: f32 = 22.0;
/// How long a card takes to come, to go, and to another place.
const COMES_MS: u64 = 380;
const GOES_MS: u64 = 200;
const MOVES_MS: u64 = 260;
/// The ring runs out in so many steps.
const RING: u16 = 120;
const RING_R: f32 = 16.5;
const RING_LINE: f32 = 2.0;

/// How many steps of a card's ring are left, and how long until there is
/// one less.
fn ring_of(card: &ShellToastV1, now_ms: u64) -> (u16, u64) {
    let (life, lived) = (card.life_ms().max(1), card.lived_ms(now_ms));
    let steps = u64::from(RING);
    let gone = (lived * steps / life).min(steps);
    let next = ((gone + 1) * life).div_ceil(steps);
    ((steps - gone) as u16, next.saturating_sub(lived).max(1))
}

/// The sign of a notice: what it is about, or how it is meant.
fn sign_of(notice: &ShellNoticeV1) -> Icon {
    match notice.open {
        ShellNoticeOpenV1::Update | ShellNoticeOpenV1::UpdateApply(_) => Icon::Parcel,
        ShellNoticeOpenV1::Settings => Icon::Gear,
        ShellNoticeOpenV1::Window(_) | ShellNoticeOpenV1::Reopen => Icon::Windows,
        ShellNoticeOpenV1::OldData(_) => Icon::Disk,
        ShellNoticeOpenV1::Picture => Icon::Camera,
        ShellNoticeOpenV1::Mac => Icon::Messages,
        ShellNoticeOpenV1::Again { .. } => Icon::Alert,
        ShellNoticeOpenV1::Nothing => match notice.kind {
            ShellNoticeKindV1::Info => Icon::Bell,
            ShellNoticeKindV1::Ok => Icon::Done,
            ShellNoticeKindV1::Attention => Icon::Alert,
        },
    }
}

/// The lines a card says, each with its size, its height and whether it is
/// what is told first, and where its buttons are.
struct Plan {
    h: i32,
    lines: Vec<(alloc::string::String, u16, i32, bool)>,
    /// The top of the first line.
    top: i32,
    buttons: Vec<(ButtonOf, &'static str, ShellRect)>,
}

impl Plan {
    fn new(th: &ShellThemeV1, card: &ShellToastV1) -> Self {
        let room = W - WORDS_X - PAD;
        let (first, more) = notices::told(card.notice.text.as_str());
        let mut lines = Vec::new();
        let mut say = |words: &str, (px, step): (u16, i32), is_first: bool| {
            let mut style = th.text(px, [0; 3]);
            if is_first {
                style = style.semibold();
            }
            // Larger letters take higher lines.
            let step = step.max(i32::from(style.px) + 3);
            // A line of semibold is a little wider than it was measured.
            let narrow = if is_first { room * 24 / 25 } else { room };
            let (cut, count) = wrapped(th, px, words, narrow);
            lines.push((words[..cut].trim_end().into(), px, step, is_first));
            if count > 1 {
                let rest = ellipsized(words[cut..].trim_start(), style, room);
                lines.push((rest, px, step, is_first));
            }
        };
        say(first, FIRST, true);
        if let Some(more) = more {
            say(more, MORE, false);
        }
        let words: i32 = lines.iter().map(|(_, _, step, _)| step).sum();
        // Few words stand beside the middle of the sign.
        let top = PAD + ((SIGN - words) / 2).max(0);
        let mut foot = PAD + words.max(SIGN);
        let mut buttons = Vec::new();
        let wanted = card.offers();
        if wanted.iter().flatten().next().is_some() {
            let widths = |(_, label): &(ButtonOf, &str)| widgets::button_width(th, label);
            let whole: i32 = wanted
                .iter()
                .flatten()
                .map(|one| widths(one) + BUTTON_GAP)
                .sum::<i32>()
                - BUTTON_GAP;
            // Under the words, or from the card's edge when they are many.
            let from = if whole <= room { WORDS_X } else { PAD };
            let mut at = (from, foot + 10);
            for (which, label) in wanted.into_iter().flatten() {
                let w = widgets::button_width(th, label).min(W - PAD * 2);
                if at.0 + w > W - PAD && at.0 > from {
                    at = (from, at.1 + BUTTON_H + 6);
                }
                let r = ShellRect {
                    x: at.0,
                    y: at.1,
                    w,
                    h: BUTTON_H,
                };
                buttons.push((which, label, r));
                at.0 = r.right() + BUTTON_GAP;
            }
            foot = at.1 + BUTTON_H;
        }
        Self {
            h: foot + PAD,
            lines,
            top,
            buttons,
        }
    }
}

/// Where a card is and how much of it is there, in units from the upper
/// left corner of the first one at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
struct At {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// How much of the card is to be seen, and how much of what it says.
    there: f32,
    words: f32,
}

impl At {
    fn between(self, to: Self, t: f32) -> Self {
        let mid = |a: f32, b: f32| a + (b - a) * t;
        Self {
            x: mid(self.x, to.x),
            y: mid(self.y, to.y),
            w: mid(self.w, to.w),
            h: mid(self.h, to.h),
            there: mid(self.there, to.there),
            words: mid(self.words, to.words),
        }
    }
}

/// A card on its way to its place.
#[derive(Clone, Copy, Debug)]
struct Way {
    /// Which card: what it says and when it came.
    of: (ShellNoticeV1, u64),
    /// It is on its way out.
    goes: bool,
    from: At,
    to: At,
    since: u64,
    takes: u64,
}

impl Way {
    fn at(&self, now_ms: u64, moves: bool) -> At {
        if !moves || self.is_done(now_ms) {
            return self.to;
        }
        let gone = now_ms.saturating_sub(self.since);
        let t = motion::ease_out(motion::progress(gone, self.takes));
        self.from.between(self.to, t)
    }

    fn is_done(&self, now_ms: u64) -> bool {
        self.from == self.to || now_ms.saturating_sub(self.since) >= self.takes
    }
}

/// What a card looks like, without its ring.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    notice: ShellNoticeV1,
    th: ShellThemeV1,
    color: Rgb,
    /// How far each button is lit, and whether it is held down.
    touches: [(u32, bool); 3],
}

/// A card as it is shown at a step: its place in pixels, how much of it is
/// there and of its words, of 256, and how much of its ring is left.
#[derive(Clone, Copy, PartialEq)]
struct Shown {
    r: ShellRect,
    there: u32,
    words: u32,
    ring: u16,
    drawn: Drawn,
}

/// The cards as they hang on a desk. See the module.
pub struct ShellHungV1 {
    ways: [Option<Way>; KEPT],
    /// They lie below each other.
    apart: bool,
    glass: Option<Glass>,
    /// Each as it was last drawn, without its ring.
    kept: [Option<(Drawn, Image)>; KEPT],
    own: Image,
    /// The ground of those that wait behind the first.
    blank: Image,
    stage: Image,
    sheet: Image,
    last: Option<[Option<Shown>; KEPT]>,
}

impl Default for ShellHungV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellHungV1 {
    pub const fn new() -> Self {
        const NONE: Image = Image {
            w: 0,
            h: 0,
            px: Vec::new(),
        };
        Self {
            ways: [None; KEPT],
            apart: false,
            glass: None,
            kept: [const { None }; KEPT],
            own: NONE,
            blank: NONE,
            stage: NONE,
            sheet: NONE,
            last: None,
        }
    }

    /// The cards went, or are shown another way.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Highest safe resting position on the screen, in device pixels.
    /// Even as the card leaves upwards, its shadow clears the controls.
    pub fn resting_top(fullscreen: bool, tiled: bool) -> i32 {
        let bar = if fullscreen {
            0
        } else {
            to_px(SHELL_TOP_BAR_H)
        };
        if fullscreen || tiled {
            bar + to_px(CLIENT_HEADER) + to_px(LEAVES_UP as i32) + to_px(Stand::NEAR.room().1)
        } else {
            bar + to_px(BELOW_BAR)
        }
    }

    /// How wide the cards are, and how far their foot reaches when all of
    /// them have come to where they belong, in units.
    pub fn extent(&self) -> (i32, i32) {
        let foot = self
            .ways
            .iter()
            .flatten()
            .filter(|way| way.to.there > 0.0)
            .map(|way| way.to.y + way.to.h)
            .fold(0.0, f32::max);
        (W, libm::ceilf(foot) as i32)
    }

    /// Where each card belongs now; one whose place is another one than
    /// before sets out for it.
    pub fn arrange(&mut self, cards: &ShellToastsV1, th: &ShellThemeV1, now_ms: u64, moves: bool) {
        let held = cards.iter().any(|card| card.held_since.is_some());
        let apart = held
            && cards
                .iter()
                .filter(|card| card.folding_ms.is_none())
                .count()
                > 1;
        self.apart = apart;
        let heights: [f32; KEPT] = core::array::from_fn(|at| {
            cards.items[at].map_or(0.0, |card| Plan::new(th, &card).h as f32)
        });
        let stands = |at: &usize| cards.items[*at].is_some_and(|card| card.folding_ms.is_none());
        let front = (0..KEPT).find(stands).map_or(heights[0], |at| heights[at]);
        let before = self.ways;
        let mut next = [None; KEPT];
        // How many stand before the card, and where the next one lies.
        let (mut rank, mut below) = (0usize, 0.0f32);
        for at in 0..KEPT {
            let Some(card) = cards.items[at] else {
                continue;
            };
            let of = (card.notice, card.shown_ms);
            let known = before.iter().flatten().find(|way| way.of == of);
            let own = heights[at];
            let goes = card.folding_ms.is_some();
            let to = if goes {
                // It leaves from where it belonged.
                let from = known.map_or(
                    At {
                        x: 0.0,
                        y: 0.0,
                        w: W as f32,
                        h: own,
                        there: 0.0,
                        words: 1.0,
                    },
                    |way| way.to,
                );
                match known {
                    Some(way) if way.to.there == 0.0 => from,
                    _ => At {
                        y: from.y - LEAVES_UP,
                        there: 0.0,
                        ..from
                    },
                }
            } else {
                let back = rank.min(SHELL_TOASTS_SHOWN) as f32;
                let to = if apart {
                    At {
                        x: 0.0,
                        y: below,
                        w: W as f32,
                        h: own,
                        there: 1.0,
                        words: 1.0,
                    }
                } else {
                    At {
                        x: STEP_INSET * back,
                        y: STEP_Y * back,
                        w: W as f32 - STEP_INSET * back * 2.0,
                        h: if rank == 0 { own } else { front },
                        there: BEHIND.get(rank).copied().unwrap_or(0.0),
                        words: if rank == 0 { 1.0 } else { 0.0 },
                    }
                };
                rank += 1;
                below += own + GAP as f32;
                to
            };
            next[at] = Some(match known {
                Some(way) if way.to == to => Way { goes, ..*way },
                Some(way) => Way {
                    of,
                    goes,
                    from: way.at(now_ms, moves),
                    to,
                    since: now_ms,
                    takes: if to.there == 0.0 { GOES_MS } else { MOVES_MS },
                },
                // A new one comes from beyond the edge of the screen.
                None => Way {
                    of,
                    goes,
                    from: At {
                        x: (W + EDGE) as f32,
                        ..to
                    },
                    to,
                    since: now_ms,
                    takes: COMES_MS,
                },
            });
        }
        self.ways = next;
    }

    /// Where card `at` is on the screen at `now_ms`, in pixels from the
    /// upper left corner of the first one at rest, how much of it is there
    /// and of its words.
    fn lies(&self, at: usize, now_ms: u64, moves: bool) -> Option<(ShellRect, u32, u32)> {
        let place = self.ways[at]?.at(now_ms, moves);
        let scale = shell_scale().quarters() as f32 / 4.0;
        let px = |units: f32| libm::roundf(units * scale) as i32;
        let of = |share: f32| libm::roundf(share.clamp(0.0, 1.0) * 256.0) as u32;
        let there = of(place.there);
        (there > 0).then(|| {
            let r = ShellRect {
                x: px(place.x),
                y: px(place.y),
                w: px(place.w).max(1),
                h: px(place.h).max(1),
            };
            (r, there, of(place.words))
        })
    }

    /// What the point (`x`, `y`) is on, in pixels from the upper left corner
    /// of the first card at rest.
    pub fn hit(
        &self,
        cards: &ShellToastsV1,
        th: &ShellThemeV1,
        now_ms: u64,
        moves: bool,
        (x, y): (i32, i32),
    ) -> Option<ShellToastHitV1> {
        let scale = shell_scale();
        for at in 0..KEPT {
            let Some((r, _, words)) = self.lies(at, now_ms, moves) else {
                continue;
            };
            let Some(card) = cards.items[at].filter(|card| card.folding_ms.is_none()) else {
                continue;
            };
            if !r.contains(x, y) {
                continue;
            }
            let on = (words > 128).then(|| {
                // What it says keeps its middle while it is narrower.
                let aside = (to_px(W) - r.w) / 2;
                let own = (scale.units(x - r.x + aside), scale.units(y - r.y));
                Plan::new(th, &card)
                    .buttons
                    .into_iter()
                    .find(|(_, _, place)| place.contains(own.0, own.1))
            });
            return Some(match on.flatten() {
                Some((which, ..)) => which.on(at as u8),
                None => ShellToastHitV1::Card(at as u8),
            });
        }
        None
    }

    /// Whether a point is on the cards or between two of them: the pointer
    /// on its way from one to the next does not leave them.
    pub fn reaches(&self, now_ms: u64, moves: bool, (x, y): (i32, i32)) -> bool {
        let mut all: Option<ShellRect> = None;
        for at in 0..KEPT {
            if self.ways[at].is_none_or(|way| way.to.there == 0.0) {
                continue;
            }
            let Some((r, ..)) = self.lies(at, now_ms, moves) else {
                continue;
            };
            all = Some(all.map_or(r, |all| {
                let (x, y) = (all.x.min(r.x), all.y.min(r.y));
                ShellRect {
                    x,
                    y,
                    w: all.right().max(r.right()) - x,
                    h: all.bottom().max(r.bottom()) - y,
                }
            }));
        }
        all.is_some_and(|all| all.contains(x, y))
    }

    /// When the cards next look different by themselves.
    pub fn deadline(&self, cards: &ShellToastsV1, now_ms: u64, moves: bool) -> Option<u64> {
        let lights = cards
            .hover
            .is_some_and(|(_, since)| now_ms.saturating_sub(since) < motion::TOUCH_MS);
        // One that was not arranged yet comes with the next step.
        let new = cards.items.iter().flatten().any(|card| {
            let of = (card.notice, card.shown_ms);
            let way = self.ways.iter().flatten().find(|way| way.of == of);
            way.is_none_or(|way| way.goes != card.folding_ms.is_some())
        });
        let goes = |way: &Way| !way.is_done(now_ms);
        if moves && (lights || new || self.ways.iter().flatten().any(goes)) {
            return Some(now_ms.saturating_add(16));
        }
        cards
            .iter()
            .filter(|card| card.held_since.is_none())
            .map(|card| {
                if card.folding_ms.is_some() {
                    return now_ms.saturating_add(16);
                }
                let end = card.life_ms().saturating_sub(card.lived_ms(now_ms));
                let next = if moves {
                    ring_of(card, now_ms).1.min(end)
                } else {
                    end
                };
                now_ms + next.max(1)
            })
            .min()
    }

    /// Draws the cards as they are at `now_ms` in `out`. Says where its
    /// upper left corner lies, in pixels from that of the first card at
    /// rest; `None` when they look as they did the last time.
    pub fn draw(
        &mut self,
        cards: &ShellToastsV1,
        th: &ShellThemeV1,
        accent: Rgb,
        now_ms: u64,
        moves: bool,
        out: &mut Image,
    ) -> Option<(i32, i32)> {
        let shown: [Option<Shown>; KEPT] = core::array::from_fn(|at| {
            let card = cards.items[at]?;
            let (r, there, words) = self.lies(at, now_ms, moves)?;
            let ring = if moves {
                ring_of(&card, now_ms).0
            } else {
                RING
            };
            let touch = |which: ButtonOf| {
                let part = which.on(at as u8);
                let lit = match cards.hover {
                    Some((on, since)) if on == part => {
                        let since = now_ms.saturating_sub(since);
                        widgets::touch_amount(Touch::Hover, Some(since), moves)
                    }
                    _ => 0.0,
                };
                (lit.to_bits(), cards.pressed == Some(part))
            };
            Some(Shown {
                r,
                there,
                words,
                ring,
                drawn: Drawn {
                    notice: card.notice,
                    th: *th,
                    color: card.notice.kind.color(th, accent),
                    touches: [ButtonOf::Open, ButtonOf::Back, ButtonOf::Later].map(touch),
                },
            })
        });
        if self.last == Some(shown) {
            return None;
        }
        self.last = Some(shown);

        let look = Look::of(th);
        if !self
            .glass
            .as_ref()
            .is_some_and(|glass| glass.suits(look, Stand::NEAR))
        {
            self.glass = Some(Glass::new(look, Stand::NEAR));
        }
        let glass = self.glass.as_ref()?;
        let (side, above, below) = glass.room();
        let all = || shown.iter().flatten();
        let top = all().map(|one| one.r.y).min().unwrap_or(0).min(0) - above;
        let foot = all().map(|one| one.r.bottom()).max().unwrap_or(0) + below;
        // Nothing is to be seen beyond the edge of the screen.
        let right = to_px(W + EDGE);
        out.renew((right + side) as usize, (foot - top).max(1) as usize);
        for at in (0..KEPT).rev() {
            let (Some(one), Some(card)) = (shown[at], cards.items[at]) else {
                continue;
            };
            let plan = Plan::new(th, &card);
            let size = (to_px(W).max(1) as usize, to_px(plan.h).max(1) as usize);
            if !matches!(&self.kept[at], Some((drawn, _)) if *drawn == one.drawn) {
                let mut own = Image::default();
                content(&mut own, size, &plan, &one.drawn, look);
                self.kept[at] = Some((one.drawn, own));
            }
            let Some((_, plain)) = &self.kept[at] else {
                continue;
            };
            self.own.w = plain.w;
            self.own.h = plain.h;
            self.own.px.clear();
            self.own.px.extend_from_slice(&plain.px);
            ring(&mut self.own, &one.drawn, one.ring);
            let (w, h) = (one.r.w as usize, one.r.h as usize);
            let behind = (one.words < 256).then(|| {
                // A little nearer to the light, for the first one's shadow
                // falls on them.
                let [r, g, b] = paint::mix(look.ground, look.edge, 0.1);
                let ground = 0xFF00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
                (self.blank.w, self.blank.h) = (w, h);
                self.blank.px.clear();
                self.blank.px.resize(w * h, ground);
                (&self.blank, 0, 256 - one.words)
            });
            let step = glass::Step {
                w,
                h,
                shown: [Some((&self.own, 0, one.words)), behind],
            };
            glass::laid(glass, look, &mut self.stage, &step, &mut self.sheet);
            glass::lay(
                out,
                &self.sheet,
                (one.r.x, one.r.y - above - top),
                one.there,
            );
        }
        Some((-side, top))
    }
}

/// Draws what a card says on the ground of its sheet.
fn content(out: &mut Image, (w, h): (usize, usize), plan: &Plan, drawn: &Drawn, look: Look) {
    let th = ShellThemeV1 {
        card: look.ground,
        ..drawn.th
    };
    let [r, g, b] = look.ground;
    out.w = w;
    out.h = h;
    out.px.clear();
    let ground = 0xFF00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    out.px.resize(w * h, ground);
    let Some(mut surface) = Surface::sized(&mut out.px, (W, plan.h), (w, h), th) else {
        return;
    };
    let surface = &mut surface;
    let middle = PAD + SIGN / 2;
    paint::fill_circle(
        surface,
        middle as f32,
        middle as f32,
        RING_R - 3.5,
        drawn.color,
        if th.dark() { 34 } else { 28 },
    );
    widgets::icon(surface, sign_of(&drawn.notice), middle, middle, drawn.color);
    let mut y = plan.top;
    for (words, px, step, is_first) in &plan.lines {
        let ink = if *is_first { th.ink } else { th.ink_soft };
        let mut style = th.text(*px, ink);
        if *is_first {
            style = style.semibold();
        }
        let top = th.text_top(y + step / 2, *px);
        let _ = paint::text(surface, WORDS_X, top, style, words, W - WORDS_X - 6);
        y += step;
    }
    for (which, label, place) in &plan.buttons {
        let level = match which {
            ButtonOf::Open => ButtonLevel::Primary,
            ButtonOf::Back | ButtonOf::Later => ButtonLevel::Normal,
        };
        let (lit, down) = drawn.touches[*which as usize];
        widgets::button(surface, *place, label, level, f32::from_bits(lit), down);
    }
}

/// The ring around the sign: what is left of the card's time.
fn ring(on: &mut Image, drawn: &Drawn, left: u16) {
    let scale = shell_scale().quarters() as f32 / 4.0;
    let middle = (PAD as f32 + SIGN as f32 / 2.0) * scale;
    let at = Place::new(middle, middle, 0.0, 0.0).grown(RING_R * scale);
    let line = RING_LINE * scale;
    on.arc(at, line, 0.0, 1.0, drawn.th.line, 0.1);
    let gone = 1.0 - f32::from(left.min(RING)) / f32::from(RING);
    on.arc(at, line, gone, 1.0, drawn.color, 0.95);
}

#[cfg(test)]
mod tests {
    use super::*;

    const TH: ShellThemeV1 = ShellThemeV1::MIDNIGHT.at_desk();
    const LIVE: Rgb = [0xF2, 0xA6, 0x5A];

    fn card(text: &str, open: ShellNoticeOpenV1, at_ms: u64) -> ShellNoticeV1 {
        ShellNoticeV1::new(ShellNoticeKindV1::Info, text, at_ms).opening(open)
    }

    fn stand(hung: &ShellHungV1, at: usize, now_ms: u64) -> At {
        hung.ways[at].expect("a card").at(now_ms, true)
    }

    #[test]
    fn the_window_buttons_stay_clear_while_a_card_comes_and_goes() {
        use super::super::super::scale::{DisplayScale, set_shell_scale_for_tests};

        for quarters in [4, 5, 6, 7, 8, 12, 16] {
            set_shell_scale_for_tests(DisplayScale::from_quarters(quarters));
            let mut hung = ShellHungV1::new();
            let mut cards = ShellToastsV1::EMPTY.pushed(
                card("知らせ", ShellNoticeOpenV1::Settings, 0),
                0,
                true,
            );
            let mut out = Image::default();
            assert_eq!(
                ShellHungV1::resting_top(false, false),
                to_px(SHELL_TOP_BAR_H) + to_px(6)
            );
            for now in [0, 120, COMES_MS, 1_000, 1_000 + GOES_MS / 2] {
                if now == 1_000 {
                    cards = cards.folded(0, now, true);
                }
                hung.arrange(&cards, &TH, now, true);
                let (_, y) = hung.draw(&cards, &TH, LIVE, now, true, &mut out).unwrap();
                for (whole, tiled) in [(false, true), (true, false)] {
                    let top = ShellHungV1::resting_top(whole, tiled);
                    let button = to_px(if whole { 40 } else { SHELL_TOP_BAR_H + 40 }) - 1;
                    assert!(top + y > button, "{quarters}/4 at {now} ms");
                    let at = (to_px(W - 20), button - top);
                    assert_eq!(hung.hit(&cards, &TH, now, true, at), None);
                    assert!(!hung.reaches(now, true, at));
                }
            }
            set_shell_scale_for_tests(None);
        }
    }

    #[test]
    fn every_button_of_a_card_lies_on_it_beside_the_others() {
        for scale in [85, 100, 120, 140] {
            // As large as the settings let the letters be, and larger.
            let mut th = ShellThemeV1::MIDNIGHT;
            th.font_scale = scale;
            let th = th.at_desk();
            for open in [
                ShellNoticeOpenV1::Again {
                    launch: 1,
                    back: Some((true, 3)),
                },
                ShellNoticeOpenV1::OldData(1),
                ShellNoticeOpenV1::Settings,
                ShellNoticeOpenV1::Nothing,
            ] {
                let text = "メモ 2.0 が止まりました（使えないメモリに触れた）";
                let cards = ShellToastsV1::EMPTY.pushed(card(text, open, 0), 0, true);
                let plan = Plan::new(&th, &cards.items[0].unwrap());
                let words: i32 = plan.lines.iter().map(|(_, _, step, _)| step).sum();
                assert!(plan.top + words <= plan.h - PAD + 1);
                let places: Vec<ShellRect> = plan.buttons.iter().map(|(_, _, r)| *r).collect();
                for (i, r) in places.iter().enumerate() {
                    assert!(r.x >= PAD && r.right() <= W - PAD && r.bottom() <= plan.h - PAD);
                    assert!(r.y >= plan.top + words, "{r:?} under the words");
                    for other in &places[i + 1..] {
                        let apart = r.right() <= other.x || r.bottom() <= other.y;
                        assert!(apart, "{r:?} {other:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_card_comes_from_the_edge_and_goes_up_and_the_next_moves_on_from_where_it_is() {
        let mut hung = ShellHungV1::new();
        let mut cards =
            ShellToastsV1::EMPTY.pushed(card("古い", ShellNoticeOpenV1::Settings, 0), 0, true);
        hung.arrange(&cards, &TH, 0, true);
        assert_eq!(stand(&hung, 0, 0).x, (W + EDGE) as f32);
        assert_eq!(stand(&hung, 0, COMES_MS).x, 0.0);
        // While it still comes, another one arrives before it: it goes on to
        // its new place from where it is.
        let was = stand(&hung, 0, 100);
        cards = cards.pushed(card("新しい", ShellNoticeOpenV1::Nothing, 100), 100, true);
        hung.arrange(&cards, &TH, 100, true);
        assert_eq!(stand(&hung, 1, 100), was);
        let rest = stand(&hung, 1, 2_000);
        assert_eq!((rest.x, rest.y), (STEP_INSET, STEP_Y));
        assert_eq!(rest.words, 0.0);
        assert_eq!(rest.h, stand(&hung, 0, 2_000).h, "only its foot is seen");
        // The new one is put away: it goes up, and the other one is the
        // first at once.
        cards = cards.folded(0, 3_000, true);
        hung.arrange(&cards, &TH, 3_000, true);
        let gone = stand(&hung, 0, 3_000 + GOES_MS);
        assert_eq!((gone.y, gone.there), (-LEAVES_UP, 0.0));
        let first = stand(&hung, 1, 3_000 + MOVES_MS);
        assert_eq!((first.x, first.y, first.words), (0.0, 0.0, 1.0));
        // Nothing sets out anew while nothing changes.
        let before = hung.ways.map(|way| way.map(|way| way.since));
        hung.arrange(&cards, &TH, 3_050, true);
        assert_eq!(hung.ways.map(|way| way.map(|way| way.since)), before);
    }

    #[test]
    fn under_the_pointer_they_lie_below_each_other_and_between_them_is_theirs() {
        let mut hung = ShellHungV1::new();
        let mut cards = ShellToastsV1::EMPTY;
        for (at, text) in ["一つ目のお知らせ", "二つ目", "三つ目"]
            .into_iter()
            .enumerate()
        {
            cards = cards.pushed(card(text, ShellNoticeOpenV1::Settings, at as u64), 0, true);
        }
        hung.arrange(&cards, &TH, 0, true);
        let foot = hung.extent().1;
        cards = cards.held(true, 1_000);
        hung.arrange(&cards, &TH, 1_000, true);
        let now = 1_000 + MOVES_MS;
        let mut end = 0.0;
        for at in 0..3 {
            let place = stand(&hung, at, now);
            assert_eq!((place.x, place.there, place.words), (0.0, 1.0, 1.0));
            if at > 0 {
                assert_eq!(place.y, end + GAP as f32);
                let between = (to_px(W) / 2, to_px(end as i32) + to_px(GAP) / 2);
                assert_eq!(hung.hit(&cards, &TH, now, true, between), None);
                assert!(hung.reaches(now, true, between));
            }
            end = place.y + place.h;
            // Each has its buttons there.
            let plan = Plan::new(&TH, &cards.items[at].unwrap());
            let button = plan.buttons[0].2;
            let on = (
                to_px(button.x + button.w / 2),
                to_px(place.y as i32 + button.y + button.h / 2),
            );
            let hit = hung.hit(&cards, &TH, now, true, on);
            assert_eq!(hit, Some(ShellToastHitV1::Open(at as u8)));
        }
        assert!(hung.extent().1 > foot);
        assert!(!hung.reaches(now, true, (-3, 10)));
        // Left alone, they are behind each other again.
        cards = cards.held(false, 5_000);
        hung.arrange(&cards, &TH, 5_000, true);
        assert_eq!(hung.extent().1, foot);
    }

    #[test]
    fn it_is_drawn_when_it_looks_different_and_only_then() {
        let mut hung = ShellHungV1::new();
        let notice = card("画面を写しました", ShellNoticeOpenV1::Picture, 0);
        let mut cards = ShellToastsV1::EMPTY.pushed(notice, 0, true);
        let mut out = Image::default();
        let mut now = 0;
        let mut steps = 0;
        // From step to step as it asks for them, it is another picture.
        while now < 3_000 {
            hung.arrange(&cards, &TH, now, true);
            // Into its place it goes slower than a pixel at a step.
            let new = hung.draw(&cards, &TH, LIVE, now, true, &mut out).is_some();
            assert!(
                new || (200..COMES_MS + 16).contains(&now),
                "nothing new at {now}"
            );
            assert!(hung.draw(&cards, &TH, LIVE, now, true, &mut out).is_none());
            now = hung.deadline(&cards, now, true).expect("its time runs");
            steps += 1;
        }
        assert!(steps < 100, "{steps}");
        // While the pointer is on it its time stands still, and it asks for
        // nothing.
        cards = cards.held(true, now);
        hung.arrange(&cards, &TH, now, true);
        let _ = hung.draw(&cards, &TH, LIVE, now, true, &mut out);
        assert_eq!(hung.deadline(&cards, now + 400, true), None);
        assert!(
            hung.draw(&cards, &TH, LIVE, now + 400, true, &mut out)
                .is_none()
        );
    }

    #[test]
    fn one_that_waits_out_of_sight_asks_for_no_step_of_its_own() {
        // As many as are kept, held under the pointer and left again.
        let mut hung = ShellHungV1::new();
        let mut cards = ShellToastsV1::EMPTY;
        for at in 0..KEPT as u64 {
            let text = ["一つ目", "二つ目", "三つ目", "四つ目"][at as usize % 4];
            cards = cards.pushed(card(text, ShellNoticeOpenV1::Settings, at), 0, true);
        }
        hung.arrange(&cards, &TH, 0, true);
        assert_eq!(stand(&hung, KEPT - 1, COMES_MS).there, 0.0, "out of sight");
        let mut now = COMES_MS;
        let mut steps = 0;
        while now < 2_000 {
            now = hung.deadline(&cards, now, true).expect("their time runs");
            hung.arrange(&cards, &TH, now, true);
            steps += 1;
        }
        // The rings of the cards, and no more than that.
        assert!(steps < 80, "{steps}");
        cards = cards.held(true, now);
        hung.arrange(&cards, &TH, now, true);
        assert_eq!(hung.deadline(&cards, now + MOVES_MS, true), None);
        // It goes from where nobody sees it, and is known to go.
        cards = cards.held(false, now).folded(KEPT - 1, now, true);
        hung.arrange(&cards, &TH, now, true);
        assert!(hung.ways[KEPT - 1].is_some_and(|way| way.goes));
    }

    #[test]
    fn without_motion_it_stands_where_it_belongs_until_it_is_gone() {
        let mut hung = ShellHungV1::new();
        let cards = ShellToastsV1::EMPTY.pushed(
            card("保存しました", ShellNoticeOpenV1::Nothing, 0),
            0,
            false,
        );
        hung.arrange(&cards, &TH, 0, false);
        let mut out = Image::default();
        assert!(hung.draw(&cards, &TH, LIVE, 0, false, &mut out).is_some());
        assert_eq!(hung.lies(0, 0, false).unwrap().0.x, 0);
        assert_eq!(
            hung.deadline(&cards, 0, false),
            Some(super::super::SHELL_TOAST_LIFE_MS)
        );
        assert!(hung.draw(&cards, &TH, LIVE, 900, false, &mut out).is_none());
    }
}
