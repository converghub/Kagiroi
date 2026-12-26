//! Wake need of one native D4 Orchestrator loop pass (#164).
//!
//! The loop blocks on the bits its producers ring: the spawn request doorbell
//! (EventTx -> `IPC_STOR`) and the Kernel's creator-event readiness
//! (`EXECUTION_LIFECYCLE`). `TIMER0` is requested only for a real deadline or
//! for unfinished work whose producer rings no bit. This module is pure: every
//! input comes from the caller, and it never waits, retries or yields.
use abi::waitset::WaitSetFlags as WaitSet;

/// What can create work for the next pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoopWakeNeedV1 {
    /// Only a producer bit can create work.
    EventOnly,
    /// A real deadline at this authority time (ms), in addition to the bits.
    At(u64),
    /// Unfinished work whose producer rings no bit: re-evaluate next tick.
    NextTick,
}

impl LoopWakeNeedV1 {
    /// The earlier of two needs. `NextTick` dominates; `EventOnly` adds none.
    pub(super) const fn earliest(self, other: Self) -> Self {
        match (self, other) {
            (Self::NextTick, _) | (_, Self::NextTick) => Self::NextTick,
            (Self::At(left), Self::At(right)) => Self::At(if left < right { left } else { right }),
            (Self::At(due), Self::EventOnly) | (Self::EventOnly, Self::At(due)) => Self::At(due),
            (Self::EventOnly, Self::EventOnly) => Self::EventOnly,
        }
    }

    pub(super) const fn deadline(due_ms: Option<u64>) -> Self {
        match due_ms {
            Some(due) => Self::At(due),
            None => Self::EventOnly,
        }
    }

    /// Unfinished work without a producer bit when `pending` holds.
    pub(super) const fn unfinished(pending: bool) -> Self {
        if pending {
            Self::NextTick
        } else {
            Self::EventOnly
        }
    }
}

/// The producer bits every pass waits on.
pub(super) const fn loop_event_mask_v1() -> WaitSet {
    WaitSet::from_bits_retain(WaitSet::IPC_STOR.bits() | WaitSet::EXECUTION_LIFECYCLE.bits())
}

/// One registered wait: the mask, and the TIMER0 deadline in ms from now
/// (`None` with TIMER0 in the mask is the Kernel's next tick).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LoopWaitV1 {
    pub(super) mask: WaitSet,
    pub(super) timeout_ms: Option<u64>,
}

pub(super) fn loop_wait_v1(need: LoopWakeNeedV1, now_ms: u64) -> LoopWaitV1 {
    let events = loop_event_mask_v1();
    let with_timer = WaitSet::from_bits_retain(events.bits() | WaitSet::TIMER0.bits());
    match need {
        LoopWakeNeedV1::EventOnly => LoopWaitV1 {
            mask: events,
            timeout_ms: None,
        },
        LoopWakeNeedV1::NextTick => LoopWaitV1 {
            mask: with_timer,
            timeout_ms: None,
        },
        // A due or past deadline still crosses one bounded 1 ms wait.
        LoopWakeNeedV1::At(due_ms) => LoopWaitV1 {
            mask: with_timer,
            timeout_ms: Some(due_ms.saturating_sub(now_ms).max(1)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LoopWakeNeedV1::{At, EventOnly, NextTick};

    #[test]
    fn earliest_keeps_the_nearest_obligation() {
        assert_eq!(EventOnly.earliest(EventOnly), EventOnly);
        assert_eq!(EventOnly.earliest(At(9)), At(9));
        assert_eq!(At(9).earliest(EventOnly), At(9));
        assert_eq!(At(9).earliest(At(4)), At(4));
        assert_eq!(At(4).earliest(At(9)), At(4));
        for need in [EventOnly, At(1), NextTick] {
            assert_eq!(need.earliest(NextTick), NextTick);
            assert_eq!(NextTick.earliest(need), NextTick);
        }
        assert_eq!(LoopWakeNeedV1::deadline(None), EventOnly);
        assert_eq!(LoopWakeNeedV1::deadline(Some(7)), At(7));
        assert_eq!(LoopWakeNeedV1::unfinished(false), EventOnly);
        assert_eq!(LoopWakeNeedV1::unfinished(true), NextTick);
    }

    #[test]
    fn idle_wait_has_no_timer_and_deadlines_are_relative() {
        let idle = loop_wait_v1(EventOnly, 100);
        assert_eq!(idle.timeout_ms, None);
        assert!(idle.mask.contains(WaitSet::IPC_STOR));
        assert!(idle.mask.contains(WaitSet::EXECUTION_LIFECYCLE));
        assert!(!idle.mask.contains(WaitSet::TIMER0));

        let tick = loop_wait_v1(NextTick, 100);
        assert_eq!(tick.timeout_ms, None);
        assert!(tick.mask.contains(WaitSet::TIMER0) && tick.mask.contains(idle.mask));

        let later = loop_wait_v1(At(350), 100);
        assert_eq!(later.timeout_ms, Some(250));
        assert!(later.mask.contains(WaitSet::TIMER0) && later.mask.contains(idle.mask));
        assert_eq!(loop_wait_v1(At(100), 100).timeout_ms, Some(1));
        assert_eq!(loop_wait_v1(At(40), 100).timeout_ms, Some(1));
    }
}
