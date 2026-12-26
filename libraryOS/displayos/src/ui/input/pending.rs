//! Keep keys behind an accepted Memo/City switch in the same bounded FIFO.
//! Capture ordinary clients exactly once. No compositor, client, editor or
//! render operation runs while the FIFO lock is held.

use crate::drivers::keyboard::{self, KeyEvent};
use crate::ui::{client_seat, compositor, memo, shell_palette};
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
    // Some(shift) marks F4 and its still-queued suffix. Shift is part of
    // the press (e.g. Shift+Left), not a property of the eventual frame.
    switch: Option<bool>,
}

pub(crate) enum Delivery {
    Shell(KeyEvent),
    Consumed,
    Cancelled,
}

impl Captured {
    pub(crate) fn record(event: UiInput, pending: bool) -> Option<Self> {
        let mut switch = None;
        if let UiInput::Key(key) = event {
            if (pending || matches!(key, KeyEvent::F4))
                && !client_seat::takes_keys()
                && (memo::has_keyboard()
                    || (shell_palette::city_has_keyboard()
                        && !super::desktop_has_keys()
                        && compositor::city_from_memo()))
            {
                switch = Some(keyboard::shift_is_held());
            } else if super::route_key_event(key) && !super::should_enqueue_key_for_shell(key) {
                return None;
            }
        }
        Some(Self { event, switch })
    }

    pub(crate) fn deliver(self) -> Delivery {
        let UiInput::Key(key) = self.event else {
            return Delivery::Consumed;
        };
        let Some(shift) = self.switch else {
            return Delivery::Shell(key);
        };
        if super::is_memo_key(key) {
            memo::take_key(key, shift);
            Delivery::Consumed
        } else if super::is_global_key(key)
            || super::desktop_has_keys()
            || shell_palette::city_has_keyboard()
        {
            Delivery::Shell(key)
        } else {
            // The covered Memo was closed, hidden, or lost focus. Do not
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
        if item.switch.is_some() {
            self.switches += 1;
        }
        (true, evicted)
    }

    pub(crate) fn pop(&mut self) -> Option<Captured> {
        let item = self.items.dequeue()?;
        if item.switch.is_some() {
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
