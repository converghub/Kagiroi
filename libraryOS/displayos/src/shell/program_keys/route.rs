//! The current tty can continue to produce output under the spatial view.
//! Dispatch a single key. Exit the batch when the next one may target a
//! different terminal (including when motion is disabled).
use crate::drivers::keyboard::KeyEvent;
use core::ops::ControlFlow;

pub(crate) fn dispatch(
    event: KeyEvent,
    spatial: bool,
    view: impl FnOnce(&KeyEvent),
    program: impl FnOnce(&KeyEvent),
) -> ControlFlow<Option<KeyEvent>> {
    if event.is_desktop() {
        return ControlFlow::Break(Some(event));
    }
    if spatial {
        view(&event);
        return ControlFlow::Break(None);
    }
    program(&event);
    ControlFlow::Continue(())
}

/// Whether a key that nothing on a desk took ends there. The terminal is a
/// place of its own on a desk: while it has not got the keyboard nothing is
/// typed in it, and the line that stands in it is not entered. What works
/// from anywhere goes on.
pub(crate) fn ends_on_desk(event: &KeyEvent) -> bool {
    !event.is_desktop()
}

/// What opens over whatever the desktop shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverAll {
    /// The list of keys.
    Keys,
    /// What is open.
    Windows,
}

/// The key that opens something over every page. A terminal that has the
/// keyboard (`reads`) or a program in it may mean another thing by it.
pub(crate) fn over_all(event: &KeyEvent, reads: bool) -> Option<OverAll> {
    match event {
        _ if reads => None,
        KeyEvent::F1 => Some(OverAll::Keys),
        KeyEvent::F3 => Some(OverAll::Windows),
        _ => None,
    }
}
