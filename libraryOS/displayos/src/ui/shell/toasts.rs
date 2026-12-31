//! Notices as cards: a notice that arrives also stands for a while on a
//! card just above the bottom bar, at its right end, with a way to the
//! place that says more ("開く") and a way to put it away ("あとで"). A desk
//! has no bottom bar: there they hang under the top one (`hung`).
//!
//! A card rises in `motion::SHOW_MS` on the spring and holds a line of the
//! accent along its lower edge that runs out to the left in
//! `SHELL_TOAST_LIFE_MS`; when it has run out the card folds down into the
//! bar, where the notice stays as it always did (`notices.rs`), and the
//! messages keep it (`history.rs`). While the pointer is on the cards their
//! lines stand still. A newer card stands in front; the older ones step
//! back `STEP_Y` up, a little narrower on both sides and fainter, never
//! scaled, and at most `SHELL_TOASTS_SHOWN` show.
//!
//! Everything here is a pure function of the cards and the time. The
//! compositor shows the image above the windows as it does a menu
//! (`ui::shell_toast`), so a card never hides under the terminal, and a
//! press beside the cards goes to what lies under them.

extern crate alloc;

mod hung;

pub use hung::{SHELL_HUNG_EDGE, ShellHungV1};

use super::carry::{self, ShellCarryImageV1};
use super::layout::ShellRect;
use super::motion;
use super::notices::{ShellNoticeOpenV1, ShellNoticeV1};
use super::paint::{self, Rgb, Surface};
use super::scale::{to_px, to_units};
use super::theme::ShellThemeV1;
use super::widgets::{self, ButtonLevel, Touch};

/// How long a card's line takes to run out while nothing holds it.
pub const SHELL_TOAST_LIFE_MS: u64 = 5_000;
/// The same for a card that asks for an answer ("入れる", "もう一度開く"): its
/// button is nowhere else, and the person may be busy in a program.
pub const SHELL_TOAST_ASK_LIFE_MS: u64 = 30_000;
/// Cards that show at once; an older one waits behind them unseen.
pub const SHELL_TOASTS_SHOWN: usize = 3;
/// Cards kept: those shown and one more.
const KEPT: usize = SHELL_TOASTS_SHOWN + 1;
/// Width of a card.
pub const SHELL_TOAST_W: i32 = 320;
/// How far an older card stands above the one in front of it, and how much
/// narrower it is on each side.
const STEP_Y: i32 = 10;
const STEP_INSET: i32 = 6;
/// How far below its place a card starts to rise from, and where it folds
/// to.
const RISE: i32 = 60;
/// From the card to the bar under it, and to the right edge.
pub const SHELL_TOAST_MARGIN: i32 = 10;
/// Room the image keeps around the cards for their shadow.
const SIDE: i32 = 16;
const ABOVE: i32 = 8;
/// The same below them, where the shadow falls: it reaches over the edge of
/// the bar and ends there in nothing.
const BELOW: i32 = SIDE;
/// Inside a card.
const PAD: i32 = 10;
const TEXT_PX: u16 = super::theme::SHELL_TEXT_BODY;
const LINE_H: i32 = 18;
const BUTTON_H: i32 = 22;
const BUTTON_GAP: i32 = 6;
/// How faint each step back makes a card, out of 255.
const STEP_FADE: u32 = 77;

/// The words of a card's buttons.
pub const SHELL_TOAST_OPEN: &str = "開く";
pub const SHELL_TOAST_APPLY: &str = "入れる";
pub const SHELL_TOAST_AGAIN: &str = "もう一度開く";
/// What the button says that opens what was open before a restart.
pub const SHELL_TOAST_REOPEN: &str = "開き直す";
pub const SHELL_TOAST_OLD_DATA: &str = "データも戻す";
pub const SHELL_TOAST_SEE: &str = "見る";
pub const SHELL_TOAST_BACK: &str = "前の版に戻す";
pub const SHELL_TOAST_LATER: &str = "あとで";

/// One card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellToastV1 {
    pub notice: ShellNoticeV1,
    /// When it came.
    pub shown_ms: u64,
    /// How long its line stood still while the pointer was on the cards.
    held_ms: u64,
    /// Since when the pointer is on the cards, while it is.
    held_since: Option<u64>,
    /// When it began to fold down; `None` while it stands.
    pub folding_ms: Option<u64>,
    /// Its place among the cards when its place last changed, in
    /// sixteenths of a step, and when that was: it moves to its new place
    /// on the spring.
    from_rank16: i32,
    rank_ms: u64,
}

impl ShellToastV1 {
    /// How long its line takes to run out.
    fn life_ms(&self) -> u64 {
        match self.notice.open {
            ShellNoticeOpenV1::UpdateApply(_)
            | ShellNoticeOpenV1::Again { .. }
            | ShellNoticeOpenV1::Reopen
            | ShellNoticeOpenV1::OldData(_) => SHELL_TOAST_ASK_LIFE_MS,
            _ => SHELL_TOAST_LIFE_MS,
        }
    }

    /// How long its line has run at `now_ms`.
    fn lived_ms(&self, now_ms: u64) -> u64 {
        let held = self.held_ms
            + self
                .held_since
                .map_or(0, |since| now_ms.saturating_sub(since));
        now_ms.saturating_sub(self.shown_ms).saturating_sub(held)
    }

    /// How much of its line is left at `now_ms`, from 1.0 to 0.0.
    pub fn life_left(&self, now_ms: u64) -> f32 {
        1.0 - motion::progress(self.lived_ms(now_ms), self.life_ms())
    }

    /// What its first button says.
    fn first_button(&self) -> &'static str {
        match self.notice.open {
            ShellNoticeOpenV1::UpdateApply(_) => SHELL_TOAST_APPLY,
            ShellNoticeOpenV1::Again { .. } => SHELL_TOAST_AGAIN,
            ShellNoticeOpenV1::Reopen => SHELL_TOAST_REOPEN,
            ShellNoticeOpenV1::OldData(_) => SHELL_TOAST_OLD_DATA,
            ShellNoticeOpenV1::Picture => SHELL_TOAST_SEE,
            _ => SHELL_TOAST_OPEN,
        }
    }

    /// True when it has buttons: a place to open. A card without one holds
    /// its words alone.
    pub fn has_buttons(&self) -> bool {
        self.notice.open != ShellNoticeOpenV1::Nothing
    }

    /// Whether it has the button that takes the version before.
    fn goes_back(&self) -> bool {
        matches!(
            self.notice.open,
            ShellNoticeOpenV1::Again { back: Some(_), .. }
        )
    }

    /// What its buttons are and say. None without a place to open.
    fn offers(&self) -> [Option<(ButtonOf, &'static str)>; 3] {
        let shown = self.has_buttons();
        [
            shown.then_some((ButtonOf::Open, self.first_button())),
            self.goes_back()
                .then_some((ButtonOf::Back, SHELL_TOAST_BACK)),
            shown.then_some((ButtonOf::Later, SHELL_TOAST_LATER)),
        ]
    }

    /// Its buttons from left to right on a card in `r`: what each is, what
    /// it says and where it stands.
    fn buttons(
        &self,
        th: &ShellThemeV1,
        r: ShellRect,
    ) -> impl Iterator<Item = (ButtonOf, &'static str, ShellRect)> {
        let y = r.bottom() - 1 - PAD - BUTTON_H;
        let mut x = r.x + PAD;
        self.offers().into_iter().flatten().map({
            let th = *th;
            move |(which, label)| {
                let w = widgets::button_width(&th, label);
                let at = ShellRect {
                    x,
                    y,
                    w,
                    h: BUTTON_H,
                };
                x = at.right() + BUTTON_GAP;
                (which, label, at)
            }
        })
    }
}

/// What a point of the image is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellToastHitV1 {
    /// A card, away from its buttons: card `at`, 0 the one in front.
    Card(u8),
    Open(u8),
    /// "前の版に戻す".
    Back(u8),
    Later(u8),
}

/// Which button of a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonOf {
    Open,
    Back,
    Later,
}

impl ButtonOf {
    /// Of card `at`.
    const fn on(self, at: u8) -> ShellToastHitV1 {
        match self {
            Self::Open => ShellToastHitV1::Open(at),
            Self::Back => ShellToastHitV1::Back(at),
            Self::Later => ShellToastHitV1::Later(at),
        }
    }
}

/// The cards, the newest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellToastsV1 {
    items: [Option<ShellToastV1>; KEPT],
    /// The part the pointer is on and since when, for the buttons' touch.
    pub hover: Option<(ShellToastHitV1, u64)>,
    /// The button the pointer went down on, until it comes up.
    pub pressed: Option<ShellToastHitV1>,
}

impl Default for ShellToastsV1 {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ShellToastsV1 {
    pub const EMPTY: Self = Self {
        items: [None; KEPT],
        hover: None,
        pressed: None,
    };

    pub fn iter(&self) -> impl Iterator<Item = &ShellToastV1> + '_ {
        self.items.iter().flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.items[0].is_none()
    }

    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// Where card `at` stands among the cards at `now_ms`, in steps back:
    /// between two places while it moves.
    fn rank(&self, at: usize, now_ms: u64, moves: bool) -> f32 {
        let Some(card) = self.items[at] else {
            return at as f32;
        };
        let to = at as f32;
        let from = card.from_rank16 as f32 / 16.0;
        if !moves || from == to {
            return to;
        }
        let t = motion::ease_spring(motion::progress(
            now_ms.saturating_sub(card.rank_ms),
            motion::SHOW_MS,
        ));
        from + (to - from) * t
    }

    /// Every card takes its place as it stands at `now_ms` as the place it
    /// moves from.
    fn settle_ranks(&mut self, now_ms: u64, moves: bool) {
        let ranks: [f32; KEPT] = core::array::from_fn(|at| self.rank(at, now_ms, moves));
        for (card, rank) in self.items.iter_mut().zip(ranks) {
            if let Some(card) = card {
                card.from_rank16 = libm::roundf(rank * 16.0) as i32;
                card.rank_ms = now_ms;
            }
        }
    }

    /// The cards with a card of `notice` in front, come at `now_ms`. The
    /// oldest gives way when all places are taken. A notice without words
    /// changes nothing.
    pub fn pushed(mut self, notice: ShellNoticeV1, now_ms: u64, moves: bool) -> Self {
        if notice.text.is_empty() {
            return self;
        }
        self.settle_ranks(now_ms, moves);
        let held_since = self.items[0].and_then(|card| card.held_since);
        self.items.copy_within(..KEPT - 1, 1);
        self.items[0] = Some(ShellToastV1 {
            notice,
            shown_ms: now_ms,
            held_ms: 0,
            held_since,
            folding_ms: None,
            from_rank16: 0,
            rank_ms: now_ms,
        });
        self
    }

    /// The pointer came onto the cards (`on`) or left them at `now_ms`:
    /// their lines stand still while it is on them.
    pub fn held(mut self, on: bool, now_ms: u64) -> Self {
        for card in self.items.iter_mut().flatten() {
            match (on, card.held_since) {
                (true, None) => card.held_since = Some(now_ms),
                (false, Some(since)) => {
                    card.held_ms += now_ms.saturating_sub(since);
                    card.held_since = None;
                }
                _ => {}
            }
        }
        if !on {
            self.hover = None;
        }
        self
    }

    /// Card `at` begins to fold down at `now_ms`; without motion it is gone
    /// at once.
    pub fn folded(mut self, at: usize, now_ms: u64, moves: bool) -> Self {
        if let Some(Some(card)) = self.items.get_mut(at)
            && card.folding_ms.is_none()
        {
            card.folding_ms = Some(now_ms);
        }
        if !moves {
            self = self.ticked(now_ms, moves);
        }
        self
    }

    /// The cards whose button would do nothing any more, for what it does was
    /// done from another place: they fold down.
    pub fn settled(
        mut self,
        done: impl Fn(ShellNoticeOpenV1) -> bool,
        now_ms: u64,
        moves: bool,
    ) -> Self {
        let stands = |card: &Option<ShellToastV1>| {
            card.is_some_and(|card| card.folding_ms.is_none() && done(card.notice.open))
        };
        while let Some(at) = self.items.iter().position(stands) {
            self = self.folded(at, now_ms, moves);
        }
        self
    }

    /// The card in front that still stands, folded down: what Esc and
    /// "あとで" do. `None` when no card stands.
    pub fn front_folded(self, now_ms: u64, moves: bool) -> Option<Self> {
        let at = self
            .items
            .iter()
            .position(|card| card.is_some_and(|card| card.folding_ms.is_none()))?;
        Some(self.folded(at, now_ms, moves))
    }

    /// The cards at `now_ms`: one whose line has run out begins to fold,
    /// and one that has folded is gone. Without motion a card goes the
    /// moment its line runs out.
    pub fn ticked(mut self, now_ms: u64, moves: bool) -> Self {
        for card in self.items.iter_mut().flatten() {
            if card.folding_ms.is_none() && card.lived_ms(now_ms) >= card.life_ms() {
                card.folding_ms = Some(now_ms);
            }
        }
        let gone = |card: &ShellToastV1| {
            card.folding_ms
                .is_some_and(|at| !moves || now_ms.saturating_sub(at) >= motion::SHOW_MS)
        };
        if self.iter().any(gone) {
            self.settle_ranks(now_ms, moves);
            let mut kept = [None; KEPT];
            for (slot, card) in kept
                .iter_mut()
                .zip(self.items.iter().flatten().filter(|card| !gone(card)))
            {
                *slot = Some(*card);
            }
            self.items = kept;
            if self.is_empty() {
                self.hover = None;
                self.pressed = None;
            }
        }
        self
    }

    /// When the cards next look different by themselves, after `now_ms`:
    /// every frame while one moves, with the next pixel while only a line
    /// runs, at the moment a line runs out without motion, and `None` without
    /// cards.
    pub fn deadline(&self, now_ms: u64, moves: bool) -> Option<u64> {
        if self.is_empty() {
            return None;
        }
        if moves {
            let stands = |card: &ShellToastV1| {
                card.folding_ms.is_none()
                    && now_ms.saturating_sub(card.shown_ms.max(card.rank_ms)) >= motion::SHOW_MS
            };
            let life = self.iter().map(ShellToastV1::life_ms).min().unwrap_or(0);
            let pixel = match self.iter().all(stands) {
                true => life / to_px(SHELL_TOAST_W).max(1) as u64,
                false => 0,
            };
            return Some(now_ms.saturating_add(pixel.max(16)));
        }
        self.iter()
            .filter(|card| card.held_since.is_none())
            .map(|card| now_ms + card.life_ms().saturating_sub(card.lived_ms(now_ms)))
            .min()
            .or(Some(now_ms.saturating_add(250)))
    }

    /// The size of a card that says `notice`'s words in the look `th`.
    fn card_size(th: &ShellThemeV1, card: &ShellToastV1) -> (i32, i32) {
        let lines = wrap(th, card.notice.text.as_str(), SHELL_TOAST_W - PAD * 2).1;
        let buttons = if card.has_buttons() {
            BUTTON_GAP + BUTTON_H
        } else {
            0
        };
        (SHELL_TOAST_W, PAD * 2 + LINE_H * lines as i32 + buttons + 1)
    }

    /// The size of the image of the cards, shadow included, in device
    /// pixels: what `image` gives.
    pub fn size(&self, th: &ShellThemeV1) -> (i32, i32) {
        let (w, h) = self.size_in_units(th);
        (to_px(w), to_px(h))
    }

    /// The image's size in the shell's own units: as wide as a card and as
    /// tall as the front one with the steps behind it.
    fn size_in_units(&self, th: &ShellThemeV1) -> (i32, i32) {
        let tallest = self
            .iter()
            .map(|card| Self::card_size(th, card).1)
            .max()
            .unwrap_or(0);
        let steps = (self.len().min(SHELL_TOASTS_SHOWN) as i32 - 1).max(0);
        (
            SHELL_TOAST_W + SIDE * 2,
            ABOVE + STEP_Y * steps + tallest + BELOW,
        )
    }

    /// Where the image's top left goes on a screen whose bottom bar has its
    /// top at `bar_top` and whose right edge is `right`: the cards end
    /// `SHELL_TOAST_MARGIN` above the bar and as far from the edge. The
    /// image ends where their shadow does, so that a card rising from below
    /// comes out of the bar.
    pub fn place(&self, th: &ShellThemeV1, bar_top: i32, right: i32) -> (i32, i32) {
        // The bar and the edge come in device pixels, and so does the place.
        let (w, h) = self.size(th);
        (
            right - to_px(SHELL_TOAST_MARGIN) - w + to_px(SIDE),
            bar_top - to_px(SHELL_TOAST_MARGIN) - h + to_px(BELOW),
        )
    }

    /// Card `at` within the image at `now_ms`, and how opaque it is, out of
    /// 255; `None` for one not shown.
    fn card_rect(
        &self,
        th: &ShellThemeV1,
        at: usize,
        now_ms: u64,
        moves: bool,
    ) -> Option<(ShellRect, u32)> {
        let card = self.items.get(at).copied().flatten()?;
        let (_, image_h) = self.size_in_units(th);
        let (w, h) = Self::card_size(th, &card);
        let rank = self.rank(at, now_ms, moves);
        if rank > SHELL_TOASTS_SHOWN as f32 - 1.0 + 0.5 {
            return None;
        }
        let inset = libm::roundf(STEP_INSET as f32 * rank) as i32;
        let mut y = image_h - BELOW - h - libm::roundf(STEP_Y as f32 * rank) as i32;
        let mut alpha = (255.0 - STEP_FADE as f32 * rank).clamp(0.0, 255.0);
        if moves {
            let came = motion::progress(now_ms.saturating_sub(card.shown_ms), motion::SHOW_MS);
            if came < 1.0 {
                y += libm::roundf(RISE as f32 * (1.0 - motion::ease_spring(came))) as i32;
                alpha *= motion::ease_out(came);
            }
        }
        if let Some(from) = card.folding_ms {
            let went = if moves {
                motion::ease_out(motion::progress(
                    now_ms.saturating_sub(from),
                    motion::SHOW_MS,
                ))
            } else {
                1.0
            };
            y += libm::roundf(RISE as f32 * went) as i32;
            alpha *= 1.0 - went;
        }
        let alpha = alpha as u32;
        (alpha > 0).then_some((
            ShellRect {
                x: SIDE + inset,
                y,
                w: w - inset * 2,
                h,
            },
            alpha,
        ))
    }

    /// What the point (`x`, `y`) of the image is on; `None` beside the
    /// cards. The card in front has its buttons; behind it, a card is only
    /// a card.
    pub fn hit(
        &self,
        th: &ShellThemeV1,
        now_ms: u64,
        moves: bool,
        x: i32,
        y: i32,
    ) -> Option<ShellToastHitV1> {
        // The point comes in the image's pixels; the cards lie in units.
        let (x, y) = (to_units(x), to_units(y));
        for at in 0..KEPT {
            let Some((r, _)) = self.card_rect(th, at, now_ms, moves) else {
                continue;
            };
            if !r.contains(x, y) {
                continue;
            }
            let card = self.items[at]?;
            if card.folding_ms.is_some() {
                return None;
            }
            let on = card
                .buttons(th, r)
                .find(|(_, _, place)| place.contains(x, y));
            return Some(match on {
                Some((which, ..)) => which.on(at as u8),
                None => ShellToastHitV1::Card(at as u8),
            });
        }
        None
    }

    /// The card a hit is on.
    pub fn card(&self, at: u8) -> Option<ShellToastV1> {
        self.items.get(at as usize).copied().flatten()
    }

    /// The cards as the compositor shows them at `now_ms`, in the look `th`
    /// with the accent `accent`. The oldest is drawn first, so that the
    /// newer cards lie over it.
    pub fn image(
        &self,
        th: ShellThemeV1,
        accent: Rgb,
        now_ms: u64,
        moves: bool,
    ) -> ShellCarryImageV1 {
        let (w, h) = self.size(&th);
        let mut out = ShellCarryImageV1 {
            w,
            h,
            pw: w,
            ph: h,
            border: 0,
            px: alloc::vec![0; (w.max(0) * h.max(0)) as usize],
        };
        for at in (0..KEPT).rev() {
            let (Some(card), Some((r, alpha))) =
                (self.items[at], self.card_rect(&th, at, now_ms, moves))
            else {
                continue;
            };
            let touch = |part: ShellToastHitV1| {
                let lit = match self.hover {
                    Some((on, since)) if on == part => widgets::touch_amount(
                        Touch::Hover,
                        Some(now_ms.saturating_sub(since)),
                        moves,
                    ),
                    _ => 0.0,
                };
                (lit, self.pressed == Some(part))
            };
            let touches = [ButtonOf::Open, ButtonOf::Back, ButtonOf::Later]
                .map(|which| touch(which.on(at as u8)));
            let life = card.life_left(now_ms);
            // A card is drawn alone at its own strength and laid over the
            // ones behind it. Its line shortens with every step while the
            // rest of it stands, so the rest is drawn once and kept.
            let within = ShellRect {
                x: SIDE,
                y: SIDE,
                w: r.w,
                h: r.h,
            };
            let look = CardLook {
                notice: card.notice,
                w: r.w,
                h: r.h,
                th,
                alpha,
                touches: touches.map(|(lit, down)| (lit.to_bits(), down)),
            };
            let mut layer = kept_card(at, look, || {
                carry::image(r.w + SIDE * 2, r.h + SIDE * 2, th, alpha, |surface| {
                    draw_card(surface, within, &card, touches);
                })
            });
            draw_life_line(&mut layer, within, &th, accent, alpha, life);
            over(&mut out, &layer, to_px(r.x - SIDE), to_px(r.y - SIDE));
        }
        out
    }
}

/// Inputs to the cached card image. The life line and its accent are drawn separately.
#[derive(Clone, Copy, PartialEq)]
struct CardLook {
    notice: ShellNoticeV1,
    w: i32,
    h: i32,
    th: ShellThemeV1,
    alpha: u32,
    /// How each button is touched, as [`draw_card`] takes them.
    touches: [(u32, bool); 3],
}

/// The card last drawn at each place, without its line. Only a drawing that
/// would come out the same is taken from here, so the image stays a function
/// of the cards and the time.
static KEPT_CARDS: spin::Mutex<[Option<(CardLook, ShellCarryImageV1)>; KEPT]> =
    spin::Mutex::new([const { None }; KEPT]);

fn kept_card(
    at: usize,
    look: CardLook,
    draw: impl FnOnce() -> ShellCarryImageV1,
) -> ShellCarryImageV1 {
    let mut kept = KEPT_CARDS.lock();
    match &kept[at] {
        Some((known, image)) if *known == look => image.clone(),
        _ => {
            let image = draw();
            kept[at] = Some((look, image.clone()));
            image
        }
    }
}

/// The line along the lower edge of the card at `r` in `layer`, as long as
/// `life` leaves it: what `carry::image` at the strength `alpha` makes of an
/// opaque line of the accent.
fn draw_life_line(
    layer: &mut ShellCarryImageV1,
    r: ShellRect,
    th: &ShellThemeV1,
    accent: Rgb,
    alpha: u32,
    life: f32,
) {
    let inner = r.w - th.radius() * 2;
    let left = libm::roundf(inner as f32 * life.clamp(0.0, 1.0)) as i32;
    if left <= 0 {
        return;
    }
    // The card lies `r.x` and `r.y` units inside its image on every side:
    // the line takes the pixels `paint::fill_rect` gives it there.
    let map = super::scale::Pixels {
        scale: super::scale::shell_scale(),
        units: (r.w + r.x * 2, r.h + r.y * 2),
        px: (layer.w, layer.h),
    };
    let line = map.draw(ShellRect {
        x: r.x + th.radius(),
        y: r.bottom() - 2,
        w: left,
        h: 1,
    });
    let alpha = alpha.min(255);
    let scale = |v: u8| ((u32::from(v) * alpha + 127) / 255).min(alpha);
    let px = (alpha << 24) | (scale(accent[0]) << 16) | (scale(accent[1]) << 8) | scale(accent[2]);
    let x0 = line.x.clamp(0, layer.w);
    let x1 = line.right().clamp(0, layer.w);
    for y in line.y.max(0)..line.bottom().min(layer.h) {
        let row = (y * layer.w) as usize;
        if let Some(span) = layer.px.get_mut(row + x0 as usize..row + x1 as usize) {
            span.fill(px);
        }
    }
}

/// Lays the premultiplied `layer` over `out` with its top left at (`x`,
/// `y`); what falls outside `out` is cut.
fn over(out: &mut ShellCarryImageV1, layer: &ShellCarryImageV1, x: i32, y: i32) {
    for ly in 0..layer.h {
        let oy = y + ly;
        if oy < 0 || oy >= out.h {
            continue;
        }
        for lx in 0..layer.w {
            let ox = x + lx;
            if ox < 0 || ox >= out.w {
                continue;
            }
            let src = layer.px[(ly * layer.w + lx) as usize];
            let sa = src >> 24;
            if sa == 0 {
                continue;
            }
            let dst = &mut out.px[(oy * out.w + ox) as usize];
            let keep = 255 - sa;
            let ch = |v: u32, s: u32| (v >> s) & 0xFF;
            let mix = |s: u32| (ch(src, s) + (ch(*dst, s) * keep + 127) / 255).min(255);
            *dst = (mix(24) << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0);
        }
    }
}

/// `text` in lines no wider than `w` in the look `th`, at most two; a
/// second line that does not fit ends with "…" (`ellipsized`). Two sentences
/// stand on a line each when they can, and no two or three characters are
/// left alone on the second. Returns the byte where the second line starts,
/// and how many lines there are.
fn wrap(th: &ShellThemeV1, text: &str, w: i32) -> (usize, usize) {
    wrapped(th, TEXT_PX, text, w)
}

/// `wrap` for letters of another size.
pub(super) fn wrapped(th: &ShellThemeV1, px: u16, text: &str, w: i32) -> (usize, usize) {
    let style = th.text(px, [0; 3]);
    if paint::measure(text, style) <= w {
        return (text.len(), 1);
    }
    let mut cut = 0;
    for (at, ch) in text.char_indices() {
        if paint::measure(&text[..at + ch.len_utf8()], style) > w {
            break;
        }
        cut = at + ch.len_utf8();
    }
    // A line does not begin with a closing mark: the character before it
    // goes down with it.
    if text[cut..]
        .chars()
        .next()
        .is_some_and(|ch| "、。，．,.)）」』！？!?ー".contains(ch))
        && let Some((at, _)) = text[..cut].char_indices().next_back()
        && at > 0
    {
        cut = at;
    }
    // A Latin word is not cut: the break goes after the blank before it,
    // when there is one in the second half. Japanese breaks anywhere.
    let word = |ch: Option<char>| ch.is_some_and(|ch| ch.is_ascii_alphanumeric());
    if word(text[..cut].chars().next_back())
        && word(text[cut..].chars().next())
        && let Some(space) = text[..cut].rfind(' ')
        && space > cut / 2
    {
        cut = space + 1;
    }
    let rest = |at: usize| paint::measure(&text[at..], style);
    // Not inside a word of Japanese either: back to where one ends, in the
    // second half, when the rest has room on the second line.
    if !is_between_words(text, cut) {
        let ends = text[..cut]
            .char_indices()
            .rev()
            .map(|(at, _)| at)
            .take_while(|at| paint::measure(&text[..*at], style) >= w / 2 && rest(*at) <= w)
            .find(|at| is_between_words(text, *at));
        cut = ends.unwrap_or(cut);
    }
    let sentence = text[..cut]
        .rfind('。')
        .map(|at| at + '。'.len_utf8())
        .filter(|at| paint::measure(&text[..*at], style) >= w / 5 && rest(*at) <= w);
    if let Some(at) = sentence {
        cut = at;
    } else if rest(cut) < w / 5 {
        // Back to the end of a phrase that leaves the second line enough.
        let ends = |ch: char| "、はがをにでとへも ".contains(ch);
        cut = text[..cut]
            .char_indices()
            .rev()
            .map(|(at, ch)| (at + ch.len_utf8(), ch))
            .find(|(at, ch)| ends(*ch) && rest(*at) >= w / 5)
            .map_or(cut, |(at, _)| at);
    }
    (cut.max(1).min(text.len()), 2)
}

/// Whether one word of `text` ends at the byte `at` and another begins.
/// Japanese has no blanks: a word begins with a sign of another kind after
/// the hiragana that end the one before it, or after a mark.
fn is_between_words(text: &str, at: usize) -> bool {
    let (Some(before), Some(after)) = (text[..at].chars().next_back(), text[at..].chars().next())
    else {
        return true;
    };
    let hiragana = |ch: char| ('ぁ'..='ゟ').contains(&ch);
    if "、。，．,.)）」』！？!?ー々".contains(after) {
        return false;
    }
    if "、。！？ ".contains(before) || after == ' ' {
        return true;
    }
    if hiragana(after) || "「『（(".contains(before) {
        return false;
    }
    hiragana(before) || "）」』".contains(before) || "「『（(".contains(after)
}

/// `text` as far as it fits into `w` in `style`, ended with "…" when it
/// does not.
pub(super) fn ellipsized(
    text: &str,
    style: crate::ui::text::vector::VectorTextStyle,
    w: i32,
) -> alloc::string::String {
    if paint::measure(text, style) <= w {
        return text.into();
    }
    #[cfg(test)]
    paint::note_short(text);
    let mut out = alloc::string::String::from("…");
    for (at, ch) in text.char_indices() {
        let next = alloc::format!("{}…", &text[..at + ch.len_utf8()]);
        if paint::measure(&next, style) > w {
            break;
        }
        out = next;
    }
    out
}

/// The lines a card of width `w` (inside its padding) shows of `text` in
/// the look `th`: the first, and the second when there is one.
pub fn shell_toast_lines(
    th: &ShellThemeV1,
    text: &str,
    w: i32,
) -> (alloc::string::String, Option<alloc::string::String>) {
    let (cut, lines) = wrap(th, text, w);
    let second =
        (lines > 1).then(|| ellipsized(text[cut..].trim_start(), th.text(TEXT_PX, [0; 3]), w));
    (text[..cut].into(), second)
}

/// One card in `r`: its words and its buttons, `touches` saying how lit each
/// is and whether it is held down, in the order of [`ButtonOf`].
fn draw_card(
    surface: &mut Surface<'_>,
    r: ShellRect,
    card: &ShellToastV1,
    touches: [(f32, bool); 3],
) {
    let th = surface.th;
    widgets::sheet(surface, r);
    let style = th.text(TEXT_PX, th.ink);
    let (first, second) = shell_toast_lines(&th, card.notice.text.as_str(), r.w - PAD * 2);
    for (line, part) in core::iter::once(first.as_str())
        .chain(second.as_deref())
        .enumerate()
    {
        let cy = r.y + PAD + LINE_H * line as i32 + LINE_H / 2;
        let _ = paint::text(
            surface,
            r.x + PAD,
            th.text_top(cy, TEXT_PX),
            style,
            part,
            r.w - PAD * 2,
        );
    }
    for (which, label, place) in card.buttons(&th, r) {
        let level = match which {
            ButtonOf::Open => ButtonLevel::Primary,
            ButtonOf::Back | ButtonOf::Later => ButtonLevel::Normal,
        };
        let (lit, down) = touches[which as usize];
        widgets::button(surface, place, label, level, lit, down);
    }
    // The line that runs out to the left is laid on afterwards
    // (`draw_life_line`).
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line laid on a kept card is, pixel for pixel, the line drawn with
    /// the card: at full and reduced strength, at every length it can have.
    #[test]
    fn the_line_laid_on_a_kept_card_equals_the_line_drawn_with_it() {
        let th = ShellThemeV1::MIDNIGHT;
        let accent: Rgb = [0x3A, 0x8F, 0xE5];
        let card = ShellToastV1 {
            notice: ShellNoticeV1::new(
                super::super::notices::ShellNoticeKindV1::Info,
                "ブラウザを開きました",
                0,
            )
            .opening(ShellNoticeOpenV1::Settings),
            shown_ms: 0,
            held_ms: 0,
            held_since: None,
            folding_ms: None,
            from_rank16: 0,
            rank_ms: 0,
        };
        let (w, h) = ShellToastsV1::card_size(&th, &card);
        let within = ShellRect {
            x: SIDE,
            y: SIDE,
            w,
            h,
        };
        let touches = [(0.0, false), (0.0, false), (0.5, true)];
        for alpha in [255, 178, 101, 1] {
            let base = carry::image(w + SIDE * 2, h + SIDE * 2, th, alpha, |surface| {
                draw_card(surface, within, &card, touches);
            });
            for life in [1.0, 0.75, 0.5, 0.004, 0.0, -1.0, 2.0] {
                let drawn = carry::image(w + SIDE * 2, h + SIDE * 2, th, alpha, |surface| {
                    draw_card(surface, within, &card, touches);
                    let inner = within.w - th.radius() * 2;
                    let left = libm::roundf(inner as f32 * f32::clamp(life, 0.0, 1.0)) as i32;
                    if left > 0 {
                        paint::fill_rect(
                            surface,
                            ShellRect {
                                x: within.x + th.radius(),
                                y: within.bottom() - 2,
                                w: left,
                                h: 1,
                            },
                            accent,
                        );
                    }
                });
                let mut laid = base.clone();
                draw_life_line(&mut laid, within, &th, accent, alpha, life);
                assert!(laid == drawn, "alpha={alpha} life={life}");
            }
        }
    }

    #[test]
    fn a_kept_card_is_used_only_for_the_same_look() {
        let th = ShellThemeV1::MIDNIGHT;
        let look = |alpha| CardLook {
            notice: ShellNoticeV1::EMPTY,
            w: 7,
            h: 5,
            th,
            alpha,
            touches: [(0, false); 3],
        };
        let blank = |fill| ShellCarryImageV1 {
            w: 1,
            h: 1,
            pw: 1,
            ph: 1,
            border: 0,
            px: alloc::vec![fill],
        };
        let at = KEPT - 1;
        assert_eq!(kept_card(at, look(9), || blank(1)).px, [1]);
        assert_eq!(kept_card(at, look(9), || blank(2)).px, [1]);
        assert_eq!(kept_card(at, look(8), || blank(3)).px, [3]);
        assert_eq!(kept_card(at, look(9), || blank(4)).px, [4]);
    }
}
