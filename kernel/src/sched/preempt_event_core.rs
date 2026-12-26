use abi::sched::SchedPreemptEventV1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreemptEventQueryClaimV1 {
    pub owner_pid: u32,
    pub event_pid: u32,
    pub event_token: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreemptEventClaimErrorV1 {
    InvalidRequest,
    MissingQuery,
    ForeignOwner,
    IdentityMismatch,
}

/// A selected dispatch may take custody of its own unclaimed notification.
/// A QUERY owner (including an incomplete claim) must keep its event intact.
/// This is a selection predicate, not capability authentication or ACK authority.
pub fn unclaimed_preempt_event_matches_dispatch(
    claim: PreemptEventQueryClaimV1,
    published_pid: u32,
    published_token: u64,
    selected_pid: u32,
) -> bool {
    selected_pid != 0
        && published_pid == selected_pid
        && published_token != 0
        && claim == PreemptEventQueryClaimV1::default()
}

/// A full slot can be reused for this dispatch only when the target can take
/// its own unclaimed event. This predicate grants neither TAKE nor ACK.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn timer_preserves_published_event(
    claim: PreemptEventQueryClaimV1,
    published_pid: u32,
    published_token: u64,
    selected_pid: u32,
) -> bool {
    !unclaimed_preempt_event_matches_dispatch(claim, published_pid, published_token, selected_pid)
}

pub fn acquire_preempt_event_query_claim(
    current: PreemptEventQueryClaimV1,
    event: SchedPreemptEventV1,
    consumer_pid: u32,
) -> Result<PreemptEventQueryClaimV1, PreemptEventClaimErrorV1> {
    if !event.is_ack_request() || consumer_pid == 0 {
        return Err(PreemptEventClaimErrorV1::InvalidRequest);
    }
    if current.owner_pid != 0 && current.owner_pid != consumer_pid {
        return Err(PreemptEventClaimErrorV1::ForeignOwner);
    }
    Ok(PreemptEventQueryClaimV1 {
        owner_pid: consumer_pid,
        event_pid: event.pid,
        event_token: event.token,
    })
}

pub fn validate_preempt_event_ack_claim(
    claim: PreemptEventQueryClaimV1,
    event: SchedPreemptEventV1,
    consumer_pid: u32,
) -> Result<(), PreemptEventClaimErrorV1> {
    if !event.is_ack_request() || consumer_pid == 0 {
        return Err(PreemptEventClaimErrorV1::InvalidRequest);
    }
    if claim.owner_pid == 0 || claim.event_pid == 0 || claim.event_token == 0 {
        return Err(PreemptEventClaimErrorV1::MissingQuery);
    }
    if claim.owner_pid != consumer_pid {
        return Err(PreemptEventClaimErrorV1::ForeignOwner);
    }
    if claim.event_pid != event.pid || claim.event_token != event.token {
        return Err(PreemptEventClaimErrorV1::IdentityMismatch);
    }
    Ok(())
}

/// Decide the only safe rollback for a QUERY claim whose user copy failed.
/// A concurrent scheduler take is allowed to clear the installed claim and
/// consume the exact event; that completed transition must never be undone.
pub fn rollback_preempt_event_query_claim(
    current: PreemptEventQueryClaimV1,
    installed: PreemptEventQueryClaimV1,
    previous: PreemptEventQueryClaimV1,
    event_still_published: bool,
) -> Result<PreemptEventQueryClaimV1, PreemptEventClaimErrorV1> {
    if current == installed {
        if !event_still_published {
            return Err(PreemptEventClaimErrorV1::IdentityMismatch);
        }
        return Ok(previous);
    }
    if current == PreemptEventQueryClaimV1::default() && !event_still_published {
        return Ok(current);
    }
    Err(PreemptEventClaimErrorV1::IdentityMismatch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_event_or_consumer_claim_cannot_be_taken_using_a_timer_observation() {
        let old = SchedPreemptEventV1::with_identity(
            abi::sched::PREEMPT_EVENT_STATE_PUBLISHED,
            0,
            0x1007,
            41,
        );
        let replacement = SchedPreemptEventV1::with_identity(
            abi::sched::PREEMPT_EVENT_STATE_PUBLISHED,
            0,
            0x2007,
            42,
        );
        let clear = PreemptEventQueryClaimV1::default();
        let claim = acquire_preempt_event_query_claim(clear, old, 3).unwrap();
        for _ in 0..3 {
            assert!(timer_preserves_published_event(
                clear, old.pid, old.token, 5
            ));
            assert!(timer_preserves_published_event(
                clear,
                old.pid,
                old.token,
                replacement.pid
            ));
            assert!(timer_preserves_published_event(
                claim, old.pid, old.token, old.pid
            ));
            assert!(!timer_preserves_published_event(
                clear, old.pid, old.token, old.pid
            ));
        }
        let retagged = SchedPreemptEventV1::with_identity(
            abi::sched::PREEMPT_EVENT_STATE_PUBLISHED,
            0,
            old.pid,
            old.token + 1,
        );
        assert!(validate_preempt_event_ack_claim(claim, retagged, 3).is_err());
        assert!(timer_preserves_published_event(
            claim,
            retagged.pid,
            retagged.token,
            old.pid
        ));
        assert_eq!(validate_preempt_event_ack_claim(claim, old, 3), Ok(()));
        assert!(validate_preempt_event_ack_claim(claim, replacement, 3).is_err());
        assert!(!unclaimed_preempt_event_matches_dispatch(
            claim,
            replacement.pid,
            replacement.token,
            old.pid
        ));
        assert!(timer_preserves_published_event(
            clear,
            replacement.pid,
            replacement.token,
            old.pid
        ));
    }

    #[test]
    fn selected_dispatch_preserves_foreign_generation_and_incomplete_event() {
        for (published, token, selected) in [
            (1, 9, 0),
            (0, 9, 1),
            (1, 0, 1),
            (0x0001_2301, 9, 0x0002_2301),
            (1, 9, 2),
        ] {
            assert!(!unclaimed_preempt_event_matches_dispatch(
                PreemptEventQueryClaimV1::default(),
                published,
                token,
                selected
            ));
        }
    }

    fn published(pid: u32, token: u64) -> SchedPreemptEventV1 {
        SchedPreemptEventV1::with_identity(abi::sched::PREEMPT_EVENT_STATE_PUBLISHED, 2, pid, token)
    }

    #[test]
    fn ack_requires_exact_query_owner_generation_and_identity() {
        let event = published(0x0001_2301, 9);
        let claim = PreemptEventQueryClaimV1 {
            owner_pid: 0x0001_1201,
            event_pid: event.pid,
            event_token: event.token,
        };
        assert_eq!(
            validate_preempt_event_ack_claim(claim, event, claim.owner_pid),
            Ok(())
        );
        assert_eq!(
            validate_preempt_event_ack_claim(
                PreemptEventQueryClaimV1::default(),
                event,
                claim.owner_pid,
            ),
            Err(PreemptEventClaimErrorV1::MissingQuery)
        );
        assert_eq!(
            validate_preempt_event_ack_claim(claim, event, 0x0002_1201),
            Err(PreemptEventClaimErrorV1::ForeignOwner)
        );
        assert_eq!(
            validate_preempt_event_ack_claim(claim, published(event.pid, 10), claim.owner_pid),
            Err(PreemptEventClaimErrorV1::IdentityMismatch)
        );
    }

    #[test]
    fn query_claim_is_idempotent_for_owner_and_rejects_foreign_overwrite() {
        let event = published(0x0001_2301, 9);
        let owner = 0x0001_1201;
        let claim =
            acquire_preempt_event_query_claim(PreemptEventQueryClaimV1::default(), event, owner)
                .expect("empty claim must accept exact owner");
        assert_eq!(
            acquire_preempt_event_query_claim(claim, event, owner),
            Ok(claim)
        );
        assert_eq!(
            acquire_preempt_event_query_claim(claim, event, 0x0002_1201),
            Err(PreemptEventClaimErrorV1::ForeignOwner)
        );

        let next = published(0x0001_2301, 10);
        assert_eq!(
            acquire_preempt_event_query_claim(claim, next, owner),
            Ok(PreemptEventQueryClaimV1 {
                owner_pid: owner,
                event_pid: next.pid,
                event_token: next.token,
            })
        );
    }

    #[test]
    fn failed_copy_rolls_back_only_its_exact_live_claim() {
        let event = published(0x0001_2301, 9);
        let installed = acquire_preempt_event_query_claim(
            PreemptEventQueryClaimV1::default(),
            event,
            0x0001_1201,
        )
        .expect("install claim");
        assert_eq!(
            rollback_preempt_event_query_claim(
                installed,
                installed,
                PreemptEventQueryClaimV1::default(),
                true,
            ),
            Ok(PreemptEventQueryClaimV1::default())
        );
        assert_eq!(
            rollback_preempt_event_query_claim(
                PreemptEventQueryClaimV1::default(),
                installed,
                PreemptEventQueryClaimV1::default(),
                false,
            ),
            Ok(PreemptEventQueryClaimV1::default())
        );
        assert_eq!(
            rollback_preempt_event_query_claim(
                PreemptEventQueryClaimV1::default(),
                installed,
                PreemptEventQueryClaimV1::default(),
                true,
            ),
            Err(PreemptEventClaimErrorV1::IdentityMismatch)
        );
    }
}
