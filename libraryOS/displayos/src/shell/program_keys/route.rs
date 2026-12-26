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
