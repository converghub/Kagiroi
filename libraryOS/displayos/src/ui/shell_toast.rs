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

use crate::ui::compositor::{CARRY_TOAST, set_carry_piece};
use crate::ui::shell::{
    self, ShellNoticeOpenV1, ShellNoticeV1, ShellToastHitV1, ShellToastsV1, ShellViewV1,
};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering};

struct Shown {
    cards: ShellToastsV1,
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
    if !shell::shell_config().toasts {
        return;
    }
    // The caller holds the feed: nothing else is taken here. The next step
    // draws the card (`deadline`, `tick`).
    let mut shown = SHOWN.lock();
    shown.cards = shown.cards.pushed(notice, now(), moves());
}

/// True while a card is on the screen.
pub fn anything_shown() -> bool {
    !SHOWN.lock().cards.is_empty()
}

/// When the cards next change by themselves; `None` without cards.
pub fn deadline() -> Option<u64> {
    SHOWN.lock().cards.deadline(now(), moves())
}

/// The cards at the time of this step: lines run, cards fold and go, and
/// the image follows. Called once per shell step.
pub fn tick(now_ms: u64) {
    let cfg = shell::shell_config();
    let moves = cfg.motion;
    let mut shown = SHOWN.lock();
    if !cfg.toasts {
        shown.cards = ShellToastsV1::EMPTY;
    }
    shown.cards = shown.cards.ticked(now_ms, moves);
    if shown.cards.is_empty() {
        shown.given = None;
        if shown.at.take().is_some() {
            drop(shown);
            set_carry_piece(CARRY_TOAST, None, None);
        }
        return;
    }
    // Above the bottom bar of the shell as it is shown; the whole screen
    // when the shell is not what Dawn shows.
    let layout = crate::ui::window::shell_shown_layout().map(|l| (l.status.y, l.w));
    let screen = || crate::drivers::framebuffer::fb_size().map(|(w, h)| (h as i32, w as i32));
    let Some((bar_top, right)) = layout.or(shown.against).or_else(screen) else {
        return;
    };
    shown.against = Some((bar_top, right));
    let at = shown.cards.place(&cfg.theme, bar_top, right);
    let image = shown.cards.image(cfg.theme, cfg.accent(), now_ms, moves);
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

/// What the screen's point (`x`, `y`) is on among the cards.
fn hit_at(x: i32, y: i32) -> Option<ShellToastHitV1> {
    let th = shell::shell_config().theme;
    let shown = SHOWN.lock();
    let at = shown.at?;
    shown.cards.hit(&th, now(), moves(), x - at.0, y - at.1)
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
    let mut cards = shown.cards.held(hit.is_some(), now);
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
            // A card without buttons goes away when it is pressed, as with
            // "あとで".
            Some(ShellToastHitV1::Later(at)) | Some(ShellToastHitV1::Card(at)) => {
                let card = SHOWN.lock().cards.card(at);
                if card.is_some_and(|card| {
                    matches!(hit, Some(ShellToastHitV1::Later(_))) || !card.has_buttons()
                }) {
                    fold(at);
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
    fold(at);
    match card.notice.open {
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
