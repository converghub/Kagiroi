//! What the browser's desktop shows from one frame to the next.
//!
//! The page asks for a frame whenever it may present one, and every frame is
//! recorded whole as brushes. What a frame is made of — the layout on its
//! way, values on their way, a window that gathers or comes apart — is the
//! shell's own stage (`ShellStageV1`), shared with any display that draws
//! whole frames. This file adds only what belongs to the page: the caret's
//! blink while the console has the keyboard, and telling a frame that
//! repeats the one before, which the page need not present again.
use super::{ShellSnapshotV1, blink, browser_shell, shell};
use std::cell::{Cell, RefCell};

/// Where the caret stands: which terminal, and in what text.
type CaretPlace = (usize, usize, usize, usize);

#[derive(Default)]
struct Pace {
    caret: CaretPlace,
    caret_moved_ms: u64,
    /// What the frame before recorded, to tell a frame that repeats it.
    drawn: Option<(u64, u32, u32)>,
    wait_ms: u32,
    moving: bool,
}

thread_local! {
    static STAGE: RefCell<shell::ShellStageV1> = const { RefCell::new(shell::ShellStageV1::new()) };
    static PACE: RefCell<Pace> = RefCell::new(Pace::default());
    /// Whether the page's visitor lets things move, as last asked.
    static LIVELY: Cell<bool> = const { Cell::new(true) };
}

/// How the page asks for a frame.
#[derive(Clone, Copy)]
pub(super) struct Ask {
    pub now_ms: u64,
    /// Take up the page's values now, not at the next sample: something the
    /// user did changed them.
    pub sample: bool,
    /// The shell's motion is on and the page's visitor did not ask for less.
    pub lively: bool,
    /// The terminal has the keyboard, so its caret blinks.
    pub focused: bool,
    /// The page holds no earlier frame: this one is new to it in any case.
    pub blank: bool,
}

/// What a frame is to the page that asked for it.
#[repr(u32)]
pub(super) enum Frame {
    /// Nothing could be recorded.
    None = 0,
    /// Brushes the page has not shown yet.
    New = 1,
    /// The brushes of the frame before: there is nothing to present.
    Same = 2,
}

/// Another path recorded brushes: the next frame is new to the page.
pub(super) fn forget_frame() {
    PACE.with_borrow_mut(|pace| pace.drawn = None);
}

/// The surface changed size or density: nothing drawn before can move on.
pub(super) fn forget_surface() {
    PACE.with_borrow_mut(|pace| pace.drawn = None);
    STAGE.with_borrow_mut(|stage| stage.forget());
}

/// Milliseconds the page may let pass before it asks for the next frame.
pub(super) fn wait_ms() -> u32 {
    PACE.with_borrow(|pace| pace.wait_ms)
}

/// True while the layout, values or a window are on their way.
pub(super) fn moving() -> bool {
    PACE.with_borrow(|pace| pace.moving)
}

/// Starts a window's arrival or leaving on the stage; see
/// `ShellStageV1::begin_fx`. `lively` is the composition's motion; the
/// visitor's own wish for less motion is honored too.
pub(super) fn begin_fx(fx: shell::ShellFxV1, lively: bool, palette_open: bool) -> bool {
    STAGE.with_borrow_mut(|stage| stage.begin_fx(fx, lively && LIVELY.get(), palette_open))
}

/// False while the visitor asked for less motion.
pub(super) fn lively() -> bool {
    LIVELY.get()
}

/// Records the frame for `ask`: `layout` is where the shell is to stand and
/// `fresh` what the page's values make of its snapshot right now.
pub(super) fn advance(ask: Ask, layout: shell::ShellLayoutV1, fresh: ShellSnapshotV1) -> Frame {
    let now = ask.now_ms;
    LIVELY.set(ask.lively);
    browser_shell::note_clock(now);
    let (frame, arriving) = STAGE.with_borrow_mut(|stage| {
        let frame = stage.advance(
            shell::ShellStageAskV1 {
                now_ms: now,
                sample: ask.sample,
                lively: ask.lively,
            },
            layout,
            fresh,
        );
        (frame, stage.arriving())
    });
    PACE.with_borrow_mut(|pace| {
        if ask.blank {
            pace.drawn = None;
        }
        // The caret is shown for a while after it moved, then blinks.
        let active = browser_shell::active_terminal();
        let place = browser_shell::with_editor(active, |editor| {
            (
                active,
                editor.draft.len(),
                editor.caret_at(),
                editor.transcript.len(),
            )
        })
        .unwrap_or_default();
        if place != pace.caret {
            pace.caret = place;
            pace.caret_moved_ms = now;
        }
        let caret = if ask.lively && ask.focused {
            blink::caret_phase(now, pace.caret_moved_ms)
        } else {
            blink::CaretPhase::STEADY
        };
        if !super::record_stage_frame(&frame, caret.shown, arriving) {
            pace.drawn = None;
            pace.wait_ms = shell::SHELL_STAGE_SAMPLE_MS as u32;
            pace.moving = false;
            return Frame::None;
        }
        let blink = caret
            .next_ms
            .map_or(u64::MAX, |next| next.saturating_sub(now).max(1));
        pace.wait_ms = if frame.moving {
            0
        } else {
            frame.wait_ms.min(blink) as u32
        };
        pace.moving = frame.moving;
        let print = super::ink_fingerprint();
        if pace.drawn.replace(print) == Some(print) {
            Frame::Same
        } else {
            Frame::New
        }
    })
}
