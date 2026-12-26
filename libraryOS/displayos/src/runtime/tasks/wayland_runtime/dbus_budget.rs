//! A bounded protocol turn preserves queued bytes/messages for the next turn.
//! This is libOS work ownership, not a timeout, scheduler quantum, or auth policy.
pub(super) const POST_RETURN_CLIENTS: usize = 8;
pub(super) const IO_BYTES: usize = 4096;
pub(super) const CALLS_PER_KIND: u8 = 8;

pub(super) struct Budget {
    receives: u8,
    sends: u8,
    messages: u8,
}

impl Budget {
    pub(super) const fn new() -> Self {
        Self {
            receives: CALLS_PER_KIND,
            sends: CALLS_PER_KIND,
            messages: CALLS_PER_KIND,
        }
    }
    fn take(remaining: &mut u8) -> bool {
        if *remaining == 0 {
            false
        } else {
            *remaining -= 1;
            true
        }
    }
    pub(super) fn receive(&mut self) -> bool {
        Self::take(&mut self.receives)
    }
    pub(super) fn send(&mut self) -> bool {
        Self::take(&mut self.sends)
    }
    pub(super) fn message(&mut self) -> bool {
        Self::take(&mut self.messages)
    }
}
