// Fixed post-drain wait contract. Pending/deferred/backpressured responses do
// not demand a busy loop: existing TIMER0 re-evaluates them on the next tick.
// A rejected registered wait is retained; calling again cannot issue a second
// primitive, yield, nohang fallback or another registration.
use abi::waitset::WaitSetFlags as WaitSet;
use kagiroi_rt::{RtResult, Status};

/// Bracket the caller's existing registered wait, without selecting its mask,
/// retrying it or interpreting its result. The native D4 loop waits on its
/// producer bits with TIMER0 only as a deadline; the legacy post-drain owner
/// independently retains IPC_STOR | TIMER0.
pub(super) fn observe_registered_wait<T>(
    wait: impl FnOnce() -> T,
    enter: impl FnOnce(),
    returned: impl FnOnce(),
) -> T {
    enter();
    let outcome = wait();
    returned();
    outcome
}

pub(super) struct PostDrainIdleV1 {
    failure: Option<Status>,
}
impl PostDrainIdleV1 {
    pub(super) const fn new() -> Self {
        Self { failure: None }
    }
    pub(super) fn wait_once(&mut self, wait: impl FnOnce(WaitSet) -> RtResult<()>) -> RtResult<()> {
        self.wait_once_observed(wait, || {}, || {})
    }
    pub(super) fn wait_once_observed(
        &mut self,
        wait: impl FnOnce(WaitSet) -> RtResult<()>,
        enter: impl FnOnce(),
        returned: impl FnOnce(),
    ) -> RtResult<()> {
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        let outcome = observe_registered_wait(
            || wait(WaitSet::IPC_STOR | WaitSet::TIMER0),
            enter,
            returned,
        );
        if let Err(failure) = outcome {
            self.failure = Some(failure);
        }
        outcome
    }
}
