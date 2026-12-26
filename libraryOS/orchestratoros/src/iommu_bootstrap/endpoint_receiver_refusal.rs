//! What a Kernel status means for the receiver-lease step that issued it.
//!
//! The Kernel's writer admission on the receiver's address space is
//! nonwaiting: while the running receiver holds its own access, PROJECT
//! returns exactly `-EBUSY` and UNPROJECT returns its typed deferral, both
//! before any mapping effect. The exit of a program closes the resource table
//! for a moment, and both then return `-EAGAIN`, also before any effect. Only
//! those statuses leave the step pending; every other one is its failure.
use abi::endpoint_mmio as mmio;

pub(super) fn project_refused_before_effect(status: isize) -> bool {
    status == -abi::errno::EBUSY || status == -abi::errno::EAGAIN
}

pub(super) fn unproject_refused_before_effect(status: isize) -> bool {
    status == -abi::errno::EAGAIN
        || mmio::unproject_outcome(status) == mmio::UnprojectOutcome::DeferredReadersActive
}

/// A refusal is asked again only within the lease owner's budget; at or past
/// it the refusal becomes the step's failure.
pub(super) fn refusal_expired(elapsed: u64, budget: u64) -> bool {
    elapsed >= budget
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_effect_free_statuses_leave_a_lease_step_pending() {
        assert!(project_refused_before_effect(-abi::errno::EBUSY));
        // Taken for a failure, this one ended the start of the machine when a
        // program happened to exit at that moment.
        assert!(project_refused_before_effect(-abi::errno::EAGAIN));
        assert!(unproject_refused_before_effect(-abi::errno::EAGAIN));
        assert!(unproject_refused_before_effect(
            mmio::UNPROJECT_DEFERRED_READERS_ACTIVE
        ));
        // Success is not a refusal, and each status belongs to one operation.
        for status in [
            0,
            -abi::errno::EIO,
            -abi::errno::EPERM,
            -abi::errno::EINVAL,
            abi::errno::EBUSY,
            1,
            isize::MIN,
            isize::MAX,
            mmio::UNPROJECT_DEFERRED_READERS_ACTIVE,
            mmio::UNPROJECT_DEFERRED_READERS_ACTIVE + 1,
        ] {
            assert!(!project_refused_before_effect(status), "{status}");
        }
        for status in [
            0,
            -abi::errno::EBUSY,
            -abi::errno::EIO,
            -abi::errno::EPERM,
            1,
            isize::MIN,
            isize::MAX,
            mmio::UNPROJECT_DEFERRED_READERS_ACTIVE + 1,
        ] {
            assert!(!unproject_refused_before_effect(status), "{status}");
        }
    }

    #[test]
    fn a_refusal_is_retried_only_inside_the_owner_budget() {
        assert!(!refusal_expired(0, 90));
        assert!(!refusal_expired(89, 90));
        assert!(refusal_expired(90, 90));
        assert!(refusal_expired(u64::MAX, 90));
        // A zero budget admits no retry at all.
        assert!(refusal_expired(0, 0));
    }
}
