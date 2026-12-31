//! What the input devices do for the windows of clients, on its way to the
//! Wayland seat: every press and release of a button with the place it
//! happened, the wheel where a client takes it, and every key by its number.
//!
//! It is queued where the input arrives and taken once per service of the
//! Wayland runtime. The captured graphics workload has an input program of
//! its own and gets none of this.

pub mod keys;
pub mod pointer;
pub mod text_input;

use crate::drivers::input::keymap::keycode_bytes;
use crate::drivers::keyboard::{KeyDecoder, KeyEvent, key_layout};
use crate::ui::window::geometry::FrameEdges;
use crate::ui::window::ownership::WindowLease;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const BUILT: bool = !cfg!(feature = "mac-graphics-workload");

#[derive(Clone, Copy, Debug)]
pub(crate) enum Input {
    Button {
        button: u16,
        down: bool,
        at: (i32, i32),
        /// The client's window a press happened on.
        on: Option<WindowLease>,
        ms: u64,
    },
    Wheel {
        ticks: i32,
        at: (i32, i32),
        ms: u64,
    },
    Key {
        code: u16,
        down: bool,
        ms: u64,
        /// What a press types, as the desktop's own texts read it, and
        /// whether Shift was held.
        typed: Option<KeyEvent>,
        shift: bool,
        /// The client's window that had the keyboard then.
        on: Option<WindowLease>,
    },
    /// The desktop's own way to switch between letters and Japanese: what
    /// this key would do, without the client hearing of a key.
    Switch(KeyEvent),
}

pub(crate) type Inputs = heapless::Deque<Input, 128>;

static QUEUE: Mutex<Inputs> = Mutex::new(Inputs::new());
static LOST: AtomicBool = AtomicBool::new(false);
/// Reads every key, also while no client is there to get it, so that it
/// knows the modifiers.
static TYPED: Mutex<KeyDecoder> = Mutex::new(KeyDecoder::new());
/// Japanese is being composed for a client's field.
static COMPOSING: AtomicBool = AtomicBool::new(false);
/// A client is connected: without one nothing is queued.
static SERVED: AtomicBool = AtomicBool::new(false);

fn put(input: Input) {
    if !SERVED.load(Ordering::Acquire) {
        return;
    }
    let queued = QUEUE
        .try_lock()
        .is_some_and(|mut queue| queue.push_back(input).is_ok());
    if !queued {
        LOST.store(true, Ordering::Release);
    }
}

/// Whether the Wayland runtime serves clients, which input is queued for.
pub(crate) fn serve(clients: bool) {
    if BUILT && SERVED.swap(clients, Ordering::AcqRel) != clients {
        QUEUE.lock().clear();
        LOST.store(true, Ordering::Release);
    }
}

/// What came since the last service. `None` when some of it was lost.
pub(crate) fn take() -> Option<Inputs> {
    let inputs = core::mem::take(&mut *QUEUE.lock());
    (!LOST.swap(false, Ordering::AcqRel)).then_some(inputs)
}

/// The edges of a client's window the pointer resizes it by, or lies on: a
/// bit each for left, right, top and bottom.
static EDGES: AtomicU8 = AtomicU8::new(0);

/// Says which edges of a client's window the pointer has or is on.
pub(crate) fn set_edges(edges: Option<FrameEdges>) {
    let bits = edges.map_or(0, |e| {
        u8::from(e.left) | u8::from(e.right) << 1 | u8::from(e.top) << 2 | u8::from(e.bottom) << 3
    });
    EDGES.store(bits, Ordering::Release);
}

/// Those edges: the pointer shows the way they go.
pub(crate) fn edges() -> Option<FrameEdges> {
    let bits = EDGES.load(Ordering::Acquire);
    (bits != 0).then_some(FrameEdges {
        left: bits & 1 != 0,
        right: bits & 2 != 0,
        top: bits & 4 != 0,
        bottom: bits & 8 != 0,
    })
}

/// Edges of a button were lost on the way here: what is held is not known.
pub(crate) fn lost() {
    LOST.store(true, Ordering::Release);
}

/// A button went down or up at (x, y). `on_window` says that a floating
/// window, and not the shell or the terminal, takes a press there.
pub(crate) fn button(button: u16, down: bool, at: (i32, i32), on_window: bool) {
    if !BUILT {
        return;
    }
    let on = (down && on_window)
        .then(|| crate::ui::compositor::wayland_pointer_target(at.0, at.1))
        .flatten()
        .map(|(lease, ..)| lease);
    put(Input::Button {
        button,
        down,
        at,
        on,
        ms: crate::orchestrator::monotonic_ms(),
    });
}

/// The wheel turned at (x, y). False when no client takes it there.
pub(crate) fn wheel(ticks: i32, at: (i32, i32)) -> bool {
    if !BUILT
        || !SERVED.load(Ordering::Acquire)
        || crate::ui::compositor::wayland_pointer_target(at.0, at.1).is_none()
    {
        return false;
    }
    put(Input::Wheel {
        ticks,
        at,
        ms: crate::orchestrator::monotonic_ms(),
    });
    true
}

/// A key of the keyboard went down or up.
pub(crate) fn key(code: u16, down: bool, ms: u64) {
    if !BUILT {
        return;
    }
    let (typed, shift) = {
        let mut keys = TYPED.lock();
        let typed = keycode_bytes(code, down)
            .into_iter()
            .flatten()
            .filter_map(|byte| keys.decode(byte, key_layout()))
            .last();
        (typed, keys.shift_held())
    };
    put(Input::Key {
        code,
        down,
        ms,
        typed,
        shift,
        on: crate::ui::compositor::keyboard_client(),
    });
}

/// Switches how the keys go into the client's text that has the keyboard, as
/// `key` does on a keyboard.
pub(crate) fn switch(key: KeyEvent) {
    if BUILT {
        put(Input::Switch(key));
    }
}

/// Says whether Japanese is being composed for a client's field.
pub(crate) fn set_composing(composing: bool) {
    COMPOSING.store(composing, Ordering::Release);
}

/// Whether a key of the desktop's own is the composition's of a client's
/// field, as `memo::composes_with` says it for the Memo.
pub(crate) fn composes_with(key: &KeyEvent) -> bool {
    matches!(key, KeyEvent::F7) && COMPOSING.load(Ordering::Acquire) && takes_keys()
}

/// A client's window has the keyboard: what is typed is the client's, and
/// the terminal gets none of it.
pub(crate) fn takes_keys() -> bool {
    BUILT && SERVED.load(Ordering::Acquire) && crate::ui::compositor::keyboard_client().is_some()
}
