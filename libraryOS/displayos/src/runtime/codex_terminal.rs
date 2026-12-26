//! Bind the account transaction to the dedicated terminal's one launch.
use super::{Origin, Phase};

pub(super) struct Ticket {
    owner: Origin,
    trace: u64,
}

impl Ticket {
    pub(super) fn new(owner: Origin) -> Self {
        Self { owner, trace: 0 }
    }

    pub(super) fn pending(&self, origin: Origin) -> bool {
        self.owner == origin && self.trace == 0
    }

    pub(super) fn bind(&mut self, origin: Origin, trace: u64) {
        if self.pending(origin) && trace != 0 {
            self.trace = trace;
        }
    }

    /// None leaves the reservation with its owner. A failed enqueue
    /// releases the unbound ticket, but can never authorize a write.
    pub(super) fn finished(&self, origin: Origin, trace: u64, clean: bool) -> Option<bool> {
        (self.owner == origin && self.trace == trace).then_some(clean && trace != 0)
    }
}

/// A cancellation is sticky. Do not drop a helper that may still be
/// installing the cache. Its completion cannot launch a cancelled CLI.
#[derive(Default)]
pub(super) struct Restore {
    cancelled: bool,
}

impl Restore {
    pub(super) fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub(super) fn finished_cancelled(&self, result: Result<bool, &'static str>) -> bool {
        self.cancelled && result != Ok(false)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Retirement {
    Wait,
    Release,
    Clean,
    Unconfirmed,
}

/// Never infer that the child stopped just because its wrapper disappeared.
pub(super) fn retired(phase: Option<Phase>, now: u64, until: u64, child_ended: bool) -> Retirement {
    use Retirement::*;
    match phase {
        Some(Phase::Refused { .. }) => Release,
        Some(Phase::Running { .. } | Phase::Waiting { .. }) if now < until => Wait,
        Some(Phase::Ended {
            pid,
            status: Some(code),
        }) if child_ended && pid != 0 => {
            if code == 0 && now <= until {
                Clean
            } else {
                Release
            }
        }
        _ => Unconfirmed,
    }
}
