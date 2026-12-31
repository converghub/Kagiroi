//! Keep keys behind an accepted switch between the city and the Memo, or the
//! files, in the same bounded FIFO.
//! Capture ordinary clients exactly once. No compositor, client, editor or
//! render operation runs while the FIFO lock is held.

use crate::drivers::keyboard::{self, KeyEvent};
use crate::ui::{client_seat, compositor, shell_palette};
use heapless::spsc::Queue;

#[derive(Clone, Copy, Debug)]
pub enum UiInput {
    Key(KeyEvent),
    Pointer {
        x: i32,
        y: i32,
        buttons: u8,
        moved: bool,
    },
    Tick(u64),
}

#[derive(Clone, Copy)]
pub(crate) struct Captured {
    pub(crate) event: UiInput,
    /// F4 and its still-queued suffix.
    switch: bool,
    /// Shift as it was at the key. It is part of the press (Shift+Left,
    /// Shift+Tab), not of the frame that handles it: by then a quick hand
    /// has let go of it.
    shift: bool,
    /// Typed over the serial line of a desk.
    line: bool,
}

pub(crate) enum Delivery {
    Shell(KeyEvent),
    Consumed,
    Cancelled,
}

impl Captured {
    pub(crate) fn record(event: UiInput, pending: bool) -> Option<Self> {
        let (mut switch, mut shift) = (false, false);
        if let UiInput::Key(key) = event {
            shift = keyboard::shift_is_held();
            if (pending || matches!(key, KeyEvent::F4))
                && !client_seat::takes_keys()
                && (super::own_window_has_keyboard()
                    || (shell_palette::city_has_keyboard()
                        && !super::desktop_has_keys()
                        && compositor::city_from_own_window()))
            {
                switch = true;
            } else if super::route_key_event(key) && !super::should_enqueue_key_for_shell(key) {
                return None;
            }
        }
        Some(Self {
            event,
            switch,
            shift,
            line: false,
        })
    }

    /// A key that came over the serial line of a desk. Whoever sits at the
    /// desk goes on in the windows and the search meanwhile: the key is the
    /// terminal's, whatever has the keyboard.
    pub(crate) fn of_line(key: KeyEvent) -> Self {
        Self {
            event: UiInput::Key(key),
            switch: false,
            shift: keyboard::shift_is_held(),
            line: true,
        }
    }

    pub(crate) fn is_of_line(&self) -> bool {
        self.line
    }

    /// Whether the key was pressed with Shift.
    pub(crate) fn with_shift(&self) -> bool {
        self.shift
    }

    pub(crate) fn deliver(self) -> Delivery {
        let UiInput::Key(key) = self.event else {
            return Delivery::Consumed;
        };
        if !self.switch {
            return Delivery::Shell(key);
        }
        if super::take_own_key(key, self.shift) {
            Delivery::Consumed
        } else if super::is_global_key(key)
            || super::desktop_has_keys()
            || shell_palette::city_has_keyboard()
        {
            Delivery::Shell(key)
        } else {
            // The covered window was closed, hidden, or lost focus. Do not
            // replay its key into a new client or the terminal behind it.
            Delivery::Cancelled
        }
    }
}

pub(crate) struct InputQueue<const N: usize> {
    items: Queue<Captured, N>,
    switches: usize,
}

impl<const N: usize> InputQueue<N> {
    pub(crate) const fn new() -> Self {
        Self {
            items: Queue::new(),
            switches: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn switch_pending(&self) -> bool {
        self.switches != 0
    }

    /// Report successful admission and eviction of one older non-key.
    pub(crate) fn push(&mut self, item: Captured) -> (bool, bool) {
        let mut evicted = false;
        if self.items.enqueue(item).is_err() {
            self.remove_non_keys(|_| {
                let first = !evicted;
                evicted = true;
                first
            });
            if !evicted || self.items.enqueue(item).is_err() {
                return (false, evicted);
            }
        }
        // Never arm a switch when the F4 itself was rejected.
        if item.switch {
            self.switches += 1;
        }
        (true, evicted)
    }

    pub(crate) fn pop(&mut self) -> Option<Captured> {
        let item = self.items.dequeue()?;
        if item.switch {
            self.switches -= 1;
        }
        Some(item)
    }

    pub(crate) fn drain_non_keys(&mut self, mut drain: impl FnMut(UiInput)) {
        self.remove_non_keys(|event| {
            drain(event);
            true
        });
    }

    fn remove_non_keys(&mut self, mut remove: impl FnMut(UiInput) -> bool) {
        // One rotation preserves key order and switches. Each enqueue
        // follows one dequeue, even when the queue was initially full.
        for _ in 0..self.items.len() {
            let Some(item) = self.items.dequeue() else {
                break;
            };
            if matches!(item.event, UiInput::Key(_)) || !remove(item.event) {
                let _ = self.items.enqueue(item);
            }
        }
    }
}
