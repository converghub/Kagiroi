//! Byte positions of keyboard keymaps whose first byte carries an SCM_RIGHTS FD.
use alloc::collections::VecDeque;
use libos_common::mac_graphics_keymap::KEYMAP_PACKET_BYTES;

#[derive(Clone, Default)]
pub(super) struct Pending {
    sent: u64,
    events: VecDeque<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Write {
    pub len: usize,
    pub attach: bool,
}

impl Pending {
    pub fn queue(&mut self, buffered: usize) -> Option<()> {
        self.events
            .push_back(self.sent.checked_add(buffered as u64)?);
        Some(())
    }

    pub fn next(&self, buffered: usize) -> Option<Write> {
        let Some(&next) = self.events.front() else {
            return Some(Write {
                len: buffered,
                attach: false,
            });
        };
        let prefix = usize::try_from(next.checked_sub(self.sent)?).ok()?;
        let attach = prefix == 0;
        let len = if attach { KEYMAP_PACKET_BYTES } else { prefix };
        (len <= buffered).then_some(Write { len, attach })
    }

    pub fn written(&mut self, plan: Write, n: usize) -> Option<()> {
        if n > plan.len {
            return None;
        }
        self.sent = self.sent.checked_add(n as u64)?;
        if plan.attach && n != 0 {
            self.events.pop_front()?;
        }
        Some(())
    }
}
