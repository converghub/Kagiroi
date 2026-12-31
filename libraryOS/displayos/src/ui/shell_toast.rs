//! The cards of the notices, as they stand on the screen. What a card says
//! and how it looks are `ui::shell::ShellToastsV1`'s; this is the part that
//! touches the running system.
//!
//! The compositor shows the cards above the windows, as it does an open
//! menu (`CARRY_TOAST`), so neither the terminal nor a window has to stop
//! drawing under them, and nothing under them is kept or put back. A press
//! on a card is the card's through its release; a press beside the cards
//! goes where it would have gone. The keyboard stays where it is: Esc at an
//! empty line of the terminal puts the front card away
//! (`runtime::loop::shell_task_impl::step_input`).
//!
//! At the bench the cards stand on the bottom bar. On a desk they hang under
//! the top one (`ShellHungV1`), below a card of the bar that is open there,
//! and while the messages are open they are all in there.

use crate::ui::compositor::{CARRY_TOAST, set_carry_piece};
use crate::ui::shell::{
    self, Image, ShellBarSignV1, ShellCarryImageV1, ShellConfigV1, ShellHungV1, ShellNoticeOpenV1,
    ShellNoticeV1, ShellToastHitV1, ShellToastsV1, ShellViewV1,
};
use crate::ui::shell_raised::eased;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering};

/// Gap below a card of the bar that is open over the notices, in units.
const BELOW_CARD: i32 = 10;
/// How long the cards take to make room, and to come back.
const ROOM_MS: u64 = 220;

/// Where the cards hang on a desk, in pixels of the screen: the upper left
/// corner of the first one, its upper edge on the way from one height to
/// another.
#[derive(Clone, Copy)]
struct Hangs {
    x: i32,
    from: i32,
    to: i32,
    since: u64,
    /// The image's corner from that of the first card, and where it was last
    /// shown.
    corner: (i32, i32),
    stood: (i32, i32),
}

impl Hangs {
    fn y(&self, now_ms: u64, moves: bool) -> i32 {
        if !moves || self.from == self.to {
            return self.to;
        }
        let way = (self.to - self.from) as f32;
        self.from + libm::roundf(way * eased(self.since, now_ms, ROOM_MS)) as i32
    }

    fn is_on_its_way(&self, now_ms: u64) -> bool {
        self.from != self.to && now_ms.saturating_sub(self.since) < ROOM_MS
    }
}

struct Shown {
    cards: ShellToastsV1,
    /// How they hang on a desk; `hangs` is `None` at the bench.
    hung: ShellHungV1,
    hangs: Option<Hangs>,
    /// The top left of the image on the screen, while it is shown.
    at: Option<(i32, i32)>,
    /// The top of the bottom bar and the right edge the cards were last
    /// placed against: kept for a step that cannot read the layout.
    against: Option<(i32, i32)>,
    /// What the compositor was last given: where, how large, and a sum of
    /// its pixels. A step that would show the same again gives it nothing.
    given: Option<((i32, i32), (i32, i32), u64)>,
}

/// FNV-1a over the pixels: enough to tell one step's image from the next.
fn pixel_sum(px: &[u32]) -> u64 {
    px.iter().fold(0xcbf2_9ce4_8422_2325u64, |sum, &p| {
        (sum ^ u64::from(p)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

static SHOWN: Mutex<Shown> = Mutex::new(Shown {
    cards: ShellToastsV1::EMPTY,
    hung: ShellHungV1::new(),
    hangs: None,
    at: None,
    against: None,
    given: None,
});
/// A press that went down on a card, until it comes up.
static TAKING: AtomicBool = AtomicBool::new(false);

fn moves() -> bool {
    shell::shell_config().motion
}

fn now() -> u64 {
    crate::orchestrator::monotonic_ms()
}

/// A notice arrived (`ui::shell_feed::announce`): it gets a card when the
/// composition shows them. It is drawn with the next step.
pub fn announce(notice: ShellNoticeV1) {
    if !shell::shell_config().toasts || in_sight(&notice) {
        return;
    }
    // The caller holds the feed: nothing else is taken here. The next step
    // draws the card (`deadline`, `tick`).
    let mut shown = SHOWN.lock();
    shown.cards = shown.cards.pushed(notice, now(), moves());
}

/// Whether the work area shows what the card would open: the page itself
/// says there what became of it. Something wrong is told all the same. So
/// is what comes while the messages are open: it is the first of them.
fn in_sight(notice: &ShellNoticeV1) -> bool {
    let ui = shell::shell_ui();
    ui.bar.open == Some(ShellBarSignV1::Messages)
        || notice.open == ShellNoticeOpenV1::Update
            && notice.kind != shell::ShellNoticeKindV1::Attention
            && ui.view == ShellViewV1::Updates
}

/// True while a card is on the screen.
pub fn anything_shown() -> bool {
    !SHOWN.lock().cards.is_empty()
}

/// When the cards next change by themselves; `None` without cards.
pub fn deadline() -> Option<u64> {
    let (now, moves) = (now(), moves());
    let shown = SHOWN.lock();
    let Some(hangs) = &shown.hangs else {
        return shown.cards.deadline(now, moves);
    };
    if moves && hangs.is_on_its_way(now) {
        return Some(now.saturating_add(16));
    }
    shown.hung.deadline(&shown.cards, now, moves)
}

/// The cards at the time of this step: lines run, cards fold and go, and
/// the image follows. Called once per shell step.
pub fn tick(now_ms: u64) {
    let cfg = shell::shell_config();
    let moves = cfg.motion;
    {
        let shown = SHOWN.lock();
        if shown.cards.is_empty() && shown.at.is_none() {
            return;
        }
    }
    let layout = crate::ui::window::shell_shown_layout();
    let over = Over::now();
    let mut shown = SHOWN.lock();
    if !cfg.toasts {
        shown.cards = ShellToastsV1::EMPTY;
    }
    if over.messages {
        // They are all in there.
        shown.cards = shown.cards.settled(|_| true, now_ms, moves);
    }
    shown.cards = shown.cards.ticked(now_ms, moves);
    if shown.cards.is_empty() {
        shown.given = None;
        shown.hangs = None;
        shown.hung.clear();
        if shown.at.take().is_some() {
            drop(shown);
            set_carry_piece(CARRY_TOAST, None, None);
        }
        return;
    }
    let desk = match &layout {
        Some(layout) => layout.desk.is_some().then_some(layout.w),
        // As they were, for a step that cannot read the layout.
        None => shown
            .hangs
            .map(|_| shown.against.map_or(0, |(_, right)| right)),
    };
    if let Some(right) = desk.filter(|right| *right > 0) {
        let given = shown.hang(right, &over, &cfg, now_ms);
        drop(shown);
        if let Some((at, image)) = given {
            set_carry_piece(CARRY_TOAST, Some(at), image);
        }
        return;
    }
    if shown.hangs.take().is_some() {
        shown.hung.clear();
        shown.given = None;
    }
    // Above the bottom bar of the shell as it is shown; the whole screen
    // when the shell is not what Dawn shows.
    let layout = layout.map(|l| (l.status.y, l.w));
    let screen = || crate::drivers::framebuffer::fb_size().map(|(w, h)| (h as i32, w as i32));
    let Some((bar_top, right)) = layout.or(shown.against).or_else(screen) else {
        return;
    };
    shown.against = Some((bar_top, right));
    let look = shell::shell_look();
    let at = shown.cards.place(&look, bar_top, right);
    let image = shown.cards.image(look, cfg.accent(), now_ms, moves);
    shown.at = Some(at);
    // The line of a card moves a pixel every few steps. Between those the
    // image is the one already on the screen, and showing it again would
    // compose and present a frame that changes nothing.
    let given = Some((at, (image.w, image.h), pixel_sum(&image.px)));
    if shown.given == given {
        return;
    }
    shown.given = given;
    drop(shown);
    set_carry_piece(CARRY_TOAST, Some(at), Some(image));
}

/// What lies over the place of the cards on a desk.
struct Over {
    /// The messages of the bar are open.
    messages: bool,
    /// A window fills the screen: there is no bar.
    whole: bool,
    /// A maximized window has its controls just under the bar.
    tiled: bool,
    /// The open card of the bar: its left edge, its width, its foot.
    card: Option<(i32, i32, i32)>,
}

impl Over {
    /// Asked with nothing of the cards held: the windows and the bar have
    /// locks of their own.
    fn now() -> Self {
        Self {
            messages: shell::shell_ui().bar.open == Some(ShellBarSignV1::Messages),
            whole: crate::ui::compositor::fullscreen_window(),
            tiled: crate::ui::compositor::tile_shown(),
            card: crate::ui::shell_bar::open_card(),
        }
    }
}

type Given = ((i32, i32), Option<ShellCarryImageV1>);

impl Shown {
    /// The cards as they hang on a desk whose right edge is `right`. What
    /// the compositor is to be given: where they are, and their image when
    /// it is another one.
    fn hang(&mut self, right: i32, over: &Over, cfg: &ShellConfigV1, now_ms: u64) -> Option<Given> {
        let (look, scale) = (shell::shell_look(), shell::shell_scale());
        self.against = Some((0, right));
        self.hung.arrange(&self.cards, &look, now_ms, cfg.motion);
        let w = scale.px(self.hung.extent().0);
        let x = right - scale.px(shell::SHELL_HUNG_EDGE) - w;
        let top = ShellHungV1::resting_top(over.whole, over.tiled);
        let to = match over.card {
            Some((left, wide, foot)) if left < x + w && left + wide > x => {
                top.max(foot + scale.px(BELOW_CARD))
            }
            _ => top,
        };
        let was = self.hangs;
        let mut hangs = was.unwrap_or(Hangs {
            x,
            from: to,
            to,
            since: now_ms,
            corner: (0, 0),
            stood: (0, 0),
        });
        hangs.x = x;
        if hangs.to != to || hangs.from < top {
            // A window can be maximized while the notices are already on
            // their way. Free its buttons at once, then slide below them.
            hangs.from = hangs.y(now_ms, cfg.motion).max(top);
            hangs.to = to;
            hangs.since = now_ms;
        }
        let mut image = Image::default();
        let drawn = self.hung.draw(
            &self.cards,
            &look,
            cfg.accent(),
            now_ms,
            cfg.motion,
            &mut image,
        );
        if let Some(corner) = drawn {
            hangs.corner = corner;
        }
        let place = (
            hangs.x + hangs.corner.0,
            hangs.y(now_ms, cfg.motion) + hangs.corner.1,
        );
        let moved = was.is_none() || place != hangs.stood;
        hangs.stood = place;
        self.hangs = Some(hangs);
        self.at = Some(place);
        if drawn.is_none() {
            return moved.then_some((place, None));
        }
        let (w, h) = (image.w as i32, image.h as i32);
        let piece = ShellCarryImageV1 {
            w,
            h,
            pw: w,
            ph: h,
            border: 0,
            px: image.px,
        };
        Some((place, Some(piece)))
    }

    /// The point (`x`, `y`) of the screen, from the upper left corner of the
    /// first card on a desk.
    fn on_hung(&self, (x, y): (i32, i32), now_ms: u64) -> Option<(i32, i32)> {
        let hangs = self.hangs?;
        Some((x - hangs.x, y - hangs.y(now_ms, moves())))
    }
}

/// What the screen's point (`x`, `y`) is on among the cards.
fn hit_at(x: i32, y: i32) -> Option<ShellToastHitV1> {
    let th = shell::shell_look();
    let (now, moves) = (now(), moves());
    let shown = SHOWN.lock();
    let at = shown.at?;
    match shown.on_hung((x, y), now) {
        Some(at) => shown.hung.hit(&shown.cards, &th, now, moves, at),
        None => shown.cards.hit(&th, now, moves, x - at.0, y - at.1),
    }
}

/// True when (`x`, `y`) is on a card.
pub fn covers(x: i32, y: i32) -> bool {
    hit_at(x, y).is_some()
}

/// The pointer is at (`x`, `y`): the lines stand still while it is on the
/// cards, and the button under it lights.
pub fn hover(x: i32, y: i32) {
    let hit = hit_at(x, y);
    let now = now();
    let mut shown = SHOWN.lock();
    if shown.cards.is_empty() {
        return;
    }
    let on = hit.is_some()
        || shown
            .on_hung((x, y), now)
            .is_some_and(|at| shown.hung.reaches(now, moves(), at));
    let mut cards = shown.cards.held(on, now);
    if hit.is_none() {
        cards.hover = None;
    }
    if hit.is_some() && cards.hover.map(|(on, _)| on) != hit {
        cards.hover = hit.map(|on| (on, now));
    }
    shown.cards = cards;
}

/// The left button changed at (`x`, `y`). Returns true when the cards take
/// it: a press on a card, and everything until its release. A release on
/// the button the press went down on does what it says.
pub fn button(x: i32, y: i32, down: bool) -> bool {
    let hit = hit_at(x, y);
    if down {
        TAKING.store(hit.is_some(), Ordering::Relaxed);
        if hit.is_some() {
            SHOWN.lock().cards.pressed = hit;
        }
        return hit.is_some();
    }
    if !TAKING.swap(false, Ordering::Relaxed) {
        return false;
    }
    let pressed = core::mem::take(&mut SHOWN.lock().cards.pressed);
    if pressed.is_some() && pressed == hit {
        match hit {
            Some(ShellToastHitV1::Open(at)) => open(at),
            Some(ShellToastHitV1::Back(at)) => go_back(at),
            Some(ShellToastHitV1::Later(at)) => fold(at),
            // A card without buttons goes away when it is pressed, as with
            // "あとで". On a desk one that leads to a place leads there; what
            // would change something waits for its button.
            Some(ShellToastHitV1::Card(at)) => {
                let (card, desk) = {
                    let shown = SHOWN.lock();
                    (shown.cards.card(at), shown.hangs.is_some())
                };
                match card.map(|card| card.notice.open) {
                    Some(ShellNoticeOpenV1::Nothing) => fold(at),
                    Some(
                        ShellNoticeOpenV1::Settings
                        | ShellNoticeOpenV1::Update
                        | ShellNoticeOpenV1::Window(_)
                        | ShellNoticeOpenV1::Picture
                        | ShellNoticeOpenV1::Mac,
                    ) if desk => open(at),
                    _ => {}
                }
            }
            None => {}
        }
    }
    true
}

/// Puts card `at` away.
fn fold(at: u8) {
    let mut shown = SHOWN.lock();
    shown.cards = shown.cards.folded(at as usize, now(), moves());
}

/// The cards whose button has nothing left to do go away: it was done from
/// another place. The next step folds them (`deadline`, `tick`).
pub fn settled(done: impl Fn(ShellNoticeOpenV1) -> bool) {
    let mut shown = SHOWN.lock();
    if !shown.cards.is_empty() {
        shown.cards = shown.cards.settled(done, now(), moves());
    }
}

/// Opens what card `at` is about, and puts the card away.
fn open(at: u8) {
    let Some(card) = SHOWN.lock().cards.card(at) else {
        return;
    };
    open_notice(&card.notice);
}

/// Opens what `notice` is about, wherever it was picked, and puts its card
/// away.
pub fn open_notice(notice: &ShellNoticeV1) {
    let at = SHOWN
        .lock()
        .cards
        .iter()
        .position(|card| card.notice == *notice);
    if let Some(at) = at {
        fold(at as u8);
    }
    match notice.open {
        ShellNoticeOpenV1::Nothing => {}
        ShellNoticeOpenV1::Mac => {
            if !crate::ui::shell_palette::shows_mac() {
                crate::ui::shell_palette::toggle_mac();
            }
        }
        ShellNoticeOpenV1::Settings => crate::ui::shell_palette::show(ShellViewV1::Settings),
        ShellNoticeOpenV1::Update => crate::ui::shell_palette::show(ShellViewV1::Updates),
        ShellNoticeOpenV1::UpdateApply(token) => {
            crate::shell::commands::pkg_live_press(shell::ShellUpdatesPressV1::Apply(token));
        }
        ShellNoticeOpenV1::Window(id) => crate::ui::shell_palette::pick(id),
        ShellNoticeOpenV1::Again { launch, .. } => {
            crate::runtime::launch_report::open_again(launch)
        }
        ShellNoticeOpenV1::Picture => crate::runtime::picture::show(),
        ShellNoticeOpenV1::Reopen => crate::runtime::launch_report::reopen(),
        ShellNoticeOpenV1::OldData(launch) => {
            crate::runtime::launch_report::open_with_old_data(launch)
        }
    }
}

/// The version before the one that fell comes back, and opens.
fn go_back(at: u8) {
    let Some(card) = SHOWN.lock().cards.card(at) else {
        return;
    };
    fold(at);
    if let ShellNoticeOpenV1::Again {
        launch,
        back: Some((own, number)),
    } = card.notice.open
    {
        crate::shell::commands::pkg_live_back(own, number, launch);
    }
}

/// Esc at an empty line: the card in front goes away. False when no card
/// stands, and Esc means what it always did.
pub fn fold_front() -> bool {
    let mut shown = SHOWN.lock();
    match shown.cards.front_folded(now(), moves()) {
        Some(cards) => {
            shown.cards = cards;
            drop(shown);
            crate::ui::compositor::mark_dirty();
            true
        }
        None => false,
    }
}
