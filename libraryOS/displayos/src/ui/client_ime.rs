//! What the desktop itself shows while Japanese is typed into a client's
//! text field: in the bottom bar which way the keys go in, and at the
//! field's caret the candidates, drawn as the Memo window draws its own.
//! What is composed is shown by the client in its field.

use super::client_seat::text_input::Area;
use super::compositor::{CARRY_CANDIDATES, set_carry_piece};
use super::ime::CandidateView;
use super::memo::{look, view};
use super::shell_feed::{InputOwner, set_input};
use super::window::popup_place::{Positioner, Rect0};
use crate::util::sync::Mutex;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// The list as it stands on the screen.
struct Shown {
    look: view::Look,
    items: Vec<String>,
    selected: usize,
    before: usize,
    total: usize,
    size: (i32, i32),
}

static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
/// What the bottom bar was told last.
static SAID: Mutex<Option<bool>> = Mutex::new(None);
/// When a list that waits for the client's caret is shown without it.
static WAITS_UNTIL: AtomicU64 = AtomicU64::new(0);

/// `kana`: whether Japanese goes into the client's field that has the
/// keyboard, `None` without such a field.
pub(crate) fn say(kana: Option<bool>) {
    let mut said = SAID.lock();
    if *said == kana {
        return;
    }
    *said = kana;
    set_input(
        InputOwner::Client,
        kana.map(|kana| {
            let mut input = super::shell::ShellInputV1::EMPTY;
            input.kana = kana;
            input
        }),
    );
}

/// Shows the candidates below `caret`, or above it where they would leave
/// the screen.
pub(crate) fn show(list: &CandidateView<'_>, caret: Area) {
    let Some((screen_w, screen_h)) = crate::drivers::framebuffer::fb_size() else {
        return;
    };
    WAITS_UNTIL.store(0, Ordering::Release);
    let look = look();
    let mut guard = SHOWN.lock();
    let same = guard.as_ref().is_some_and(|shown| {
        shown.look == look
            && (shown.selected, shown.before, shown.total)
                == (list.selected, list.first, list.total)
            && shown.items.len() == list.items.len()
            && (shown.items.iter().zip(list.items))
                .all(|(shown, item)| shown.chars().eq(item.text().iter().copied()))
    });
    let mut image = None;
    if !same {
        let items: Vec<String> = list
            .items
            .iter()
            .map(|item| item.text().iter().collect())
            .collect();
        let (w, h, px) = view::candidates_image(
            &look,
            &view::Compose {
                from: 0,
                to: 0,
                phrase: (0, 0),
                candidates: &items,
                selected: list.selected,
                before: list.first,
                total: list.total,
            },
        );
        *guard = Some(Shown {
            look,
            items,
            selected: list.selected,
            before: list.first,
            total: list.total,
            size: (w, h),
        });
        image = Some(super::shell::ShellCarryImageV1 {
            w,
            h,
            pw: w,
            ph: h,
            border: 0,
            px,
        });
    }
    let Some(size) = guard.as_ref().map(|shown| shown.size) else {
        return;
    };
    let [x, y, w, h] = caret;
    // Below and to the right of the caret's bottom left; turned over or
    // moved along where the screen ends.
    let place = Positioner {
        size,
        anchor_rect: Rect0 { x, y, w, h },
        anchor: 6,
        gravity: 8,
        adjust: 1 | 2 | 8,
        offset: (-8 * look.scale / 100, 2),
    }
    .place(super::window::Rect {
        x: 0,
        y: 0,
        w: screen_w as i32,
        h: screen_h as i32,
    });
    set_carry_piece(CARRY_CANDIDATES, Some((place.x, place.y)), image);
}

/// Takes the list away.
pub(crate) fn hide() {
    WAITS_UNTIL.store(0, Ordering::Release);
    if SHOWN.lock().take().is_some() {
        set_carry_piece(CARRY_CANDIDATES, None, None);
    }
}

/// The list waits for the client to say where the caret went, but not
/// beyond `until`.
pub(crate) fn wait(until: u64) {
    WAITS_UNTIL.store(until, Ordering::Release);
}

/// When the wait for the caret is over, while there is one.
pub(crate) fn deadline() -> Option<u64> {
    let until = WAITS_UNTIL.load(Ordering::Acquire);
    (until != 0).then_some(until)
}

pub(crate) fn anything_shown() -> bool {
    SHOWN.lock().is_some()
}
