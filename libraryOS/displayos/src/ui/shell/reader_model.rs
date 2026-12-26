//! Immutable view data for the local reader trial. No paths, program
//! bytes, user file content or capabilities are exposed to the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Closed,
    Checking,
    Ready,
    Baseline,
    Trial,
    Compare,
    Provisional,
    ConfirmKeep,
    Saving,
    Retained,
    ConfirmRetire,
    Restoring,
    Restored,
    Withdrawn,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    None,
    Busy,
    NoSample,
    Changed,
    NoGain,
    Fault,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Refresh,
    Compare,
    Keep,
    Retire,
    Confirm,
    Cancel,
}

/// Captured on pointer down. A later reply, action or session invalidates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub revision: u64,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub generation: u64,
    pub at_ms: u64,
    pub phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub phase: Phase,
    pub reason: Reason,
    pub revision: u64,
    pub tag: [u8; 16],
    pub generation: Option<u64>,
    pub reads: [u8; 2],
    pub transfers: [Option<u8>; 2],
    pub history: [Option<Entry>; 4],
    pub faults: u64,
    pub verified_original: bool,
}

impl Report {
    pub const EMPTY: Self = Self {
        phase: Phase::Closed,
        reason: Reason::None,
        revision: 0,
        tag: [0; 16],
        generation: None,
        reads: [0; 2],
        transfers: [None; 2],
        history: [None; 4],
        faults: 0,
        verified_original: false,
    };

    pub fn actions(self) -> [Option<Action>; 2] {
        use Action as A;
        use Phase as P;
        match self.phase {
            P::Ready | P::Restored if self.faults == 0 => [Some(A::Compare), Some(A::Refresh)],
            P::Compare => [Some(A::Keep), Some(A::Retire)],
            // Keep starts on the left, return on the right. A fresh pointer
            // down at the same coordinates must cancel, even on a new frame.
            P::Provisional | P::Retained | P::Withdrawn => [Some(A::Refresh), Some(A::Retire)],
            P::ConfirmKeep => [Some(A::Cancel), Some(A::Confirm)],
            P::ConfirmRetire => [Some(A::Confirm), Some(A::Cancel)],
            P::Stopped | P::Restored => [Some(A::Refresh), None],
            _ => [None, None],
        }
    }

    pub fn press(self, slot: usize) -> Option<Press> {
        Some(Press {
            revision: self.revision,
            action: (*self.actions().get(slot)?)?,
        })
    }
}
