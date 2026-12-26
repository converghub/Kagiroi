//! libOS input-stop protocol. Neither a record nor elapsed time authorizes exit.
use abi::{
    eventtx::{EventTxObserveReplyV1, EventTxObserveRequestV1},
    input_lifecycle::InputLifecycleGrantV1,
};
use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentPhaseV1 {
    Prepared,
    Bound,
    Publishing,
    PublicationRejected,
    Withdrawing,
    Withdrawn,
    AwaitRequest,
    PollPending,
    RetirePending,
    AckPending,
    Completed,
    Quarantined,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetirementProgressV1 {
    Pending,
    Complete,
}

struct ParentState {
    phase: ParentPhaseV1,
    root: Option<crate::cap::Capability>,
    epochs: [Option<u64>; 2],
    pending: Option<usize>,
    observed_effect: Option<crate::eventtx::EventTxProjectionEffectV1>,
    retirement_call_active: bool,
}

// A returned Pending is resumable; an unwound/unfinished effect is not. Keep
// the latter quarantined instead of merely reopening the admission boolean.
struct RetirementCall<'a> {
    parent: &'a ParentInputLifecycleV1,
    returned: bool,
}
impl Drop for RetirementCall<'_> {
    fn drop(&mut self) {
        if !self.returned {
            let mut state = self.parent.state.lock();
            state.retirement_call_active = false;
            state.phase = ParentPhaseV1::Quarantined;
        }
    }
}
pub struct ParentInputLifecycleV1 {
    grant: InputLifecycleGrantV1,
    sources: [crate::cap::Capability; 2],
    request_baseline: EventTxObserveReplyV1,
    state: Mutex<ParentState>,
}
impl ParentInputLifecycleV1 {
    /// Sources/preview bytes come from a separately retained creation owner.
    /// This shape/baseline check is not a Kernel publication or activation.
    pub fn from_prepared(
        grant: InputLifecycleGrantV1,
        sources: [crate::cap::Capability; 2],
        baseline: EventTxObserveReplyV1,
    ) -> crate::Result<Self> {
        let full = (abi::capability::Rights::R
            | abi::capability::Rights::W
            | abi::capability::Rights::D
            | abi::capability::Rights::S)
            .bits();
        if !grant.canonical()
            || sources.iter().any(|cap| cap.rights != full || cap.mac == 0)
            || sources[0].res_id != grant.request_signal.res_id
            || sources[1].res_id != grant.completion_read.res_id
            || !baseline.canonical_for(&EventTxObserveRequestV1::new(sources[0]))
            || baseline.stats.owner_pid != grant.grantor_pid
            || baseline.stats.signals_total != 0
        {
            return Err(crate::Error::PermissionDenied);
        }
        Ok(Self {
            grant,
            sources,
            request_baseline: baseline,
            state: Mutex::new(ParentState {
                phase: ParentPhaseV1::Prepared,
                root: None,
                epochs: [None; 2],
                pending: None,
                observed_effect: None,
                retirement_call_active: false,
            }),
        })
    }
    pub fn phase(&self) -> ParentPhaseV1 {
        self.state.lock().phase
    }
    pub fn grant(&self) -> InputLifecycleGrantV1 {
        self.grant
    }
    pub fn bind_created_root(&self, root: crate::cap::Capability) -> crate::Result<()> {
        let mut state = self.state.lock();
        if state.phase != ParentPhaseV1::Prepared
            || root.res_id
                != abi::capability::ResId::make(
                    abi::proc::ENV_ROOT_RESOURCE_TYPE,
                    self.grant.target_pid,
                )
                .0
            || root.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || root.mac == 0
        {
            return Err(crate::Error::PermissionDenied);
        }
        state.root = Some(root);
        state.phase = ParentPhaseV1::Bound;
        Ok(())
    }
    fn quarantine(&self) -> crate::Error {
        self.state.lock().phase = ParentPhaseV1::Quarantined;
        crate::Error::IOError
    }
    pub fn publish_with(
        &self,
        mut project: impl FnMut(
            &abi::eventtx::EventTxProjectionRequestV1,
        ) -> crate::eventtx::EventTxProjectionEffectV1,
    ) -> crate::Result<()> {
        let root = {
            let mut state = self.state.lock();
            if state.phase != ParentPhaseV1::Bound {
                return Err(crate::Error::PermissionDenied);
            }
            state.phase = ParentPhaseV1::Publishing;
            state.root.ok_or(crate::Error::PermissionDenied)?
        };
        for slot in 0..2 {
            {
                let mut state = self.state.lock();
                state.pending = Some(slot);
                state.observed_effect = None;
            }
            let expected = [self.grant.request_signal, self.grant.completion_read][slot];
            let request = abi::eventtx::EventTxProjectionRequestV1 {
                version: 1,
                size: 56,
                operation: abi::eventtx::PROJECTION_PUBLISH_V1,
                rights: expected.rights,
                source: self.sources[slot],
                target_root: root,
                ..Default::default()
            };
            let effect = project(&request);
            self.state.lock().observed_effect = Some(effect);
            let reply = match effect {
                crate::eventtx::EventTxProjectionEffectV1::Complete(Some(reply))
                    if reply.canonical_for(&request) && reply.capability == expected =>
                {
                    reply
                }
                crate::eventtx::EventTxProjectionEffectV1::Rejected(_) => {
                    let mut state = self.state.lock();
                    state.pending = None;
                    state.phase = ParentPhaseV1::PublicationRejected;
                    return Err(crate::Error::PermissionDenied);
                }
                _ => return Err(self.quarantine()),
            };
            let mut state = self.state.lock();
            state.epochs[slot] = Some(reply.publication_epoch);
            state.pending = None;
        }
        self.state.lock().phase = ParentPhaseV1::AwaitRequest;
        Ok(())
    }
    /// Explicit pre-commit cleanup. Caller owns the actual Creating target.
    /// No absence inference or replay of an unknown effect is permitted.
    pub fn withdraw_precommit_with(
        &self,
        mut project: impl FnMut(
            &abi::eventtx::EventTxProjectionRequestV1,
        ) -> crate::eventtx::EventTxProjectionEffectV1,
    ) -> crate::Result<()> {
        let (root, epochs) = {
            let mut state = self.state.lock();
            if state.phase == ParentPhaseV1::Withdrawn {
                return Ok(());
            }
            if !matches!(
                state.phase,
                ParentPhaseV1::Bound
                    | ParentPhaseV1::PublicationRejected
                    | ParentPhaseV1::AwaitRequest
            ) || state.pending.is_some()
            {
                return Err(crate::Error::PermissionDenied);
            }
            let root = state.root.ok_or(crate::Error::PermissionDenied)?;
            state.phase = ParentPhaseV1::Withdrawing;
            (root, state.epochs)
        };
        for slot in (0..2).rev() {
            let Some(epoch) = epochs[slot] else {
                continue;
            };
            let expected = [self.grant.request_signal, self.grant.completion_read][slot];
            let request = abi::eventtx::EventTxProjectionRequestV1 {
                version: 1,
                size: 56,
                operation: abi::eventtx::PROJECTION_WITHDRAW_V1,
                rights: expected.rights,
                source: self.sources[slot],
                target_root: root,
                publication_epoch: epoch,
                ..Default::default()
            };
            {
                let mut state = self.state.lock();
                state.pending = Some(slot);
                state.observed_effect = None;
            }
            let effect = project(&request);
            self.state.lock().observed_effect = Some(effect);
            if effect != crate::eventtx::EventTxProjectionEffectV1::Complete(None) {
                return Err(self.quarantine());
            }
            let mut state = self.state.lock();
            state.epochs[slot] = None;
            state.pending = None;
        }
        self.state.lock().phase = ParentPhaseV1::Withdrawn;
        Ok(())
    }
    /// One actual request observation precedes the exact resource retirement
    /// callback. No ACK is signalled on error/interruption or from a text flag.
    pub fn poll_and_retire_with(
        &self,
        observe: impl FnOnce(&crate::cap::Capability) -> crate::Result<EventTxObserveReplyV1>,
        retire: impl FnOnce(crate::cap::Capability) -> crate::Result<RetirementProgressV1>,
        signal: impl FnOnce(&crate::cap::Capability) -> crate::Result<()>,
    ) -> crate::Result<bool> {
        let (root, resume) = {
            let mut state = self.state.lock();
            if state.phase == ParentPhaseV1::Completed {
                return Ok(true);
            }
            let resume = match state.phase {
                ParentPhaseV1::AwaitRequest => {
                    state.phase = ParentPhaseV1::PollPending;
                    false
                }
                ParentPhaseV1::RetirePending if !state.retirement_call_active => {
                    state.retirement_call_active = true;
                    true
                }
                _ => return Err(crate::Error::PermissionDenied),
            };
            (state.root.ok_or(crate::Error::PermissionDenied)?, resume)
        };
        if !resume {
            let reply = observe(&self.sources[0]).map_err(|_| self.quarantine())?;
            if !reply.canonical_for(&EventTxObserveRequestV1::new(self.sources[0]))
                || reply.resource_incarnation != self.request_baseline.resource_incarnation
                || reply.publication_epoch != self.request_baseline.publication_epoch
                || reply.stats.owner_pid != self.grant.grantor_pid
                || reply.stats.signals_total > 1
            {
                return Err(self.quarantine());
            }
            if reply.stats.signals_total == 0 {
                self.state.lock().phase = ParentPhaseV1::AwaitRequest;
                return Ok(false);
            }
            let mut state = self.state.lock();
            state.phase = ParentPhaseV1::RetirePending;
            state.retirement_call_active = true;
        }
        let mut call = RetirementCall {
            parent: self,
            returned: false,
        };
        let progress = retire(root).map_err(|_| self.quarantine())?;
        {
            let mut state = self.state.lock();
            state.retirement_call_active = false;
            call.returned = true;
            if progress == RetirementProgressV1::Pending {
                return Ok(false);
            }
            state.phase = ParentPhaseV1::AckPending;
        }
        signal(&self.sources[1]).map_err(|_| self.quarantine())?;
        self.state.lock().phase = ParentPhaseV1::Completed;
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildPhaseV1 {
    Empty,
    Arming,
    Armed,
    SignalPending,
    AwaitCompletion,
    PollPending,
    ExitPermitted,
    Quarantined,
}
impl ChildPhaseV1 {
    /// Stable diagnostic code; 0 is reserved for "not observed".
    pub const fn code(self) -> u32 {
        match self {
            Self::Empty => 1,
            Self::Arming => 2,
            Self::Armed => 3,
            Self::SignalPending => 4,
            Self::AwaitCompletion => 5,
            Self::PollPending => 6,
            Self::ExitPermitted => 7,
            Self::Quarantined => 8,
        }
    }
    pub const fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Empty,
            2 => Self::Arming,
            3 => Self::Armed,
            4 => Self::SignalPending,
            5 => Self::AwaitCompletion,
            6 => Self::PollPending,
            7 => Self::ExitPermitted,
            8 => Self::Quarantined,
            _ => return None,
        })
    }
}

/// The check inside one completion poll that refused. Every variant maps to
/// the same `PermissionDenied` as before; this only keeps which one it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildPollFailureKindV1 {
    /// Entered in a phase other than AwaitCompletion/ExitPermitted.
    Phase,
    GrantMissing,
    BaselineMissing,
    /// The observe callback itself returned an error.
    Observe(crate::Error),
    NonCanonical,
    Incarnation,
    Epoch,
    Owner,
    SignalCount,
}

/// Values the one actual poll call already held when it refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildPollFailureV1 {
    pub kind: ChildPollFailureKindV1,
    pub phase_before: ChildPhaseV1,
    pub phase_after: ChildPhaseV1,
    pub grantor_pid: Option<u32>,
    pub baseline: Option<EventTxObserveReplyV1>,
    pub reply: Option<EventTxObserveReplyV1>,
}
struct ChildState {
    phase: ChildPhaseV1,
    grant: Option<InputLifecycleGrantV1>,
    baseline: Option<EventTxObserveReplyV1>,
    completion: Option<EventTxObserveReplyV1>,
}
pub struct ChildInputLifecycleV1(Mutex<ChildState>);
impl Default for ChildInputLifecycleV1 {
    fn default() -> Self {
        Self::new()
    }
}
impl ChildInputLifecycleV1 {
    pub const fn new() -> Self {
        Self(Mutex::new(ChildState {
            phase: ChildPhaseV1::Empty,
            grant: None,
            baseline: None,
            completion: None,
        }))
    }
    pub fn phase(&self) -> ChildPhaseV1 {
        self.0.lock().phase
    }
    /// Data captured from the actual successful observation. It neither grants
    /// exit by itself nor substitutes for the retained lifecycle owner.
    pub fn completion_evidence(
        &self,
    ) -> Option<(
        InputLifecycleGrantV1,
        EventTxObserveReplyV1,
        EventTxObserveReplyV1,
    )> {
        let state = self.0.lock();
        if state.phase != ChildPhaseV1::ExitPermitted {
            return None;
        }
        Some((state.grant?, state.baseline?, state.completion?))
    }
    fn quarantine(&self) -> crate::Error {
        self.0.lock().phase = ChildPhaseV1::Quarantined;
        crate::Error::PermissionDenied
    }
    pub fn arm_with(
        &self,
        grant: InputLifecycleGrantV1,
        observe: impl FnOnce(&crate::cap::Capability) -> crate::Result<EventTxObserveReplyV1>,
    ) -> crate::Result<()> {
        if !grant.canonical() {
            return Err(crate::Error::InvalidArgument);
        }
        {
            let mut state = self.0.lock();
            if state.phase != ChildPhaseV1::Empty {
                return Err(crate::Error::PermissionDenied);
            }
            state.grant = Some(grant);
            state.phase = ChildPhaseV1::Arming;
        }
        let reply = observe(&grant.completion_read).map_err(|_| self.quarantine())?;
        if !reply.canonical_for(&EventTxObserveRequestV1::new(grant.completion_read))
            || reply.stats.owner_pid != grant.grantor_pid
            || reply.stats.signals_total != 0
        {
            return Err(self.quarantine());
        }
        let mut state = self.0.lock();
        state.baseline = Some(reply);
        state.phase = ChildPhaseV1::Armed;
        Ok(())
    }
    /// Caller must first complete its exact queue stop and normal DMA UNMAP.
    /// Attempt is durable before the one-shot signal; interruption forbids replay.
    pub fn request_after_local_retirement_with(
        &self,
        signal: impl FnOnce(&crate::cap::Capability) -> crate::Result<()>,
    ) -> crate::Result<()> {
        let cap = {
            let mut state = self.0.lock();
            if state.phase != ChildPhaseV1::Armed {
                return Err(crate::Error::PermissionDenied);
            }
            state.phase = ChildPhaseV1::SignalPending;
            state
                .grant
                .ok_or(crate::Error::PermissionDenied)?
                .request_signal
        };
        signal(&cap).map_err(|_| self.quarantine())?;
        self.0.lock().phase = ChildPhaseV1::AwaitCompletion;
        Ok(())
    }
    pub fn poll_completion_with(
        &self,
        observe: impl FnOnce(&crate::cap::Capability) -> crate::Result<EventTxObserveReplyV1>,
    ) -> crate::Result<bool> {
        self.poll_completion_observed_with(observe)
            .map_err(|_| crate::Error::PermissionDenied)
    }
    /// Same single poll as `poll_completion_with`, with the same state
    /// transitions; a refusal also returns which check refused and the values
    /// that check compared. Nothing here is re-observed or retried.
    pub fn poll_completion_observed_with(
        &self,
        observe: impl FnOnce(&crate::cap::Capability) -> crate::Result<EventTxObserveReplyV1>,
    ) -> Result<bool, ChildPollFailureV1> {
        use ChildPollFailureKindV1 as K;
        let failure = |kind,
                       phase_before,
                       phase_after,
                       grant: Option<InputLifecycleGrantV1>,
                       baseline,
                       reply| ChildPollFailureV1 {
            kind,
            phase_before,
            phase_after,
            grantor_pid: grant.map(|g| g.grantor_pid),
            baseline,
            reply,
        };
        let (grant, baseline) = {
            let mut state = self.0.lock();
            let before = state.phase;
            if before == ChildPhaseV1::ExitPermitted {
                return Ok(true);
            }
            if before != ChildPhaseV1::AwaitCompletion {
                return Err(failure(
                    K::Phase,
                    before,
                    before,
                    state.grant,
                    state.baseline,
                    None,
                ));
            }
            state.phase = ChildPhaseV1::PollPending;
            let Some(grant) = state.grant else {
                return Err(failure(
                    K::GrantMissing,
                    before,
                    state.phase,
                    None,
                    state.baseline,
                    None,
                ));
            };
            let Some(baseline) = state.baseline else {
                return Err(failure(
                    K::BaselineMissing,
                    before,
                    state.phase,
                    Some(grant),
                    None,
                    None,
                ));
            };
            (grant, baseline)
        };
        let before = ChildPhaseV1::AwaitCompletion;
        let reply = match observe(&grant.completion_read) {
            Ok(reply) => reply,
            Err(error) => {
                self.quarantine();
                return Err(failure(
                    K::Observe(error),
                    before,
                    self.phase(),
                    Some(grant),
                    Some(baseline),
                    None,
                ));
            }
        };
        let refused = if !reply.canonical_for(&EventTxObserveRequestV1::new(grant.completion_read))
        {
            Some(K::NonCanonical)
        } else if reply.resource_incarnation != baseline.resource_incarnation {
            Some(K::Incarnation)
        } else if reply.publication_epoch != baseline.publication_epoch {
            Some(K::Epoch)
        } else if reply.stats.owner_pid != grant.grantor_pid {
            Some(K::Owner)
        } else if reply.stats.signals_total > 1 {
            Some(K::SignalCount)
        } else {
            None
        };
        if let Some(kind) = refused {
            self.quarantine();
            return Err(failure(
                kind,
                before,
                self.phase(),
                Some(grant),
                Some(baseline),
                Some(reply),
            ));
        }
        if reply.stats.signals_total == 0 {
            self.0.lock().phase = ChildPhaseV1::AwaitCompletion;
            return Ok(false);
        }
        let mut state = self.0.lock();
        state.completion = Some(reply);
        state.phase = ChildPhaseV1::ExitPermitted;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parent() -> ParentInputLifecycleV1 {
        let full = (abi::capability::Rights::R
            | abi::capability::Rights::W
            | abi::capability::Rights::D
            | abi::capability::Rights::S)
            .bits();
        let sources = [
            crate::cap::Capability {
                res_id: grant().request_signal.res_id,
                rights: full,
                mac: 9,
            },
            crate::cap::Capability {
                res_id: grant().completion_read.res_id,
                rights: full,
                mac: 10,
            },
        ];
        let baseline = EventTxObserveReplyV1 {
            capability: sources[0],
            stats: abi::eventtx::EventTxStatsV1 {
                event_id: 0x11,
                ..reply(0).stats
            },
            ..reply(0)
        };
        ParentInputLifecycleV1::from_prepared(grant(), sources, baseline).unwrap()
    }
    fn root() -> crate::cap::Capability {
        crate::cap::Capability {
            res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 2).0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 11,
        }
    }
    fn publish(parent: &ParentInputLifecycleV1) {
        parent.bind_created_root(root()).unwrap();
        parent
            .publish_with(|request| {
                let cap = if request.rights == 2 {
                    grant().request_signal
                } else {
                    grant().completion_read
                };
                crate::eventtx::EventTxProjectionEffectV1::Complete(Some(
                    abi::eventtx::EventTxProjectionReplyV1 {
                        version: 1,
                        size: 32,
                        capability: cap,
                        publication_epoch: 20 + request.rights as u64,
                        ..Default::default()
                    },
                ))
            })
            .unwrap();
    }
    fn parent_request(parent: &ParentInputLifecycleV1, count: u64) -> EventTxObserveReplyV1 {
        EventTxObserveReplyV1 {
            stats: abi::eventtx::EventTxStatsV1 {
                signals_total: count,
                ..parent.request_baseline.stats
            },
            ..parent.request_baseline
        }
    }
    #[test]
    fn parent_ack_follows_exact_publication_request_and_resource_retirement() {
        let parent = parent();
        publish(&parent);
        assert!(
            !parent
                .poll_and_retire_with(
                    |_| Ok(parent_request(&parent, 0)),
                    |_| panic!("retire before request"),
                    |_| panic!("ack before request")
                )
                .unwrap()
        );
        let calls = std::cell::Cell::new(0);
        assert!(
            parent
                .poll_and_retire_with(
                    |_| Ok(parent_request(&parent, 1)),
                    |observed| {
                        assert_eq!(observed, root());
                        assert_eq!(parent.phase(), ParentPhaseV1::RetirePending);
                        calls.set(1);
                        Ok(RetirementProgressV1::Complete)
                    },
                    |cap| {
                        assert_eq!(*cap, parent.sources[1]);
                        assert_eq!(calls.get(), 1);
                        assert_eq!(parent.phase(), ParentPhaseV1::AckPending);
                        calls.set(2);
                        Ok(())
                    }
                )
                .unwrap()
        );
        assert_eq!(calls.get(), 2);
        assert!(
            parent
                .poll_and_retire_with(
                    |_| panic!("observe replay"),
                    |_| panic!("retire replay"),
                    |_| panic!("ack replay")
                )
                .unwrap()
        );
    }
    #[test]
    fn parent_rejects_publication_mismatch_and_retirement_failure_without_ack() {
        let parent = parent();
        parent.bind_created_root(root()).unwrap();
        assert!(
            parent
                .publish_with(
                    |_| crate::eventtx::EventTxProjectionEffectV1::Complete(Some(
                        Default::default()
                    ))
                )
                .is_err()
        );
        assert_eq!(parent.phase(), ParentPhaseV1::Quarantined);
        let parent = super::tests::parent();
        publish(&parent);
        assert!(
            parent
                .poll_and_retire_with(
                    |_| Ok(parent_request(&parent, 1)),
                    |_| Err(crate::Error::IOError),
                    |_| panic!("ack after failed retirement")
                )
                .is_err()
        );
        assert_eq!(parent.phase(), ParentPhaseV1::Quarantined);
        assert!(
            parent
                .poll_and_retire_with(
                    |_| panic!("unknown retirement replay"),
                    |_| panic!("replay"),
                    |_| panic!("replay")
                )
                .is_err()
        );
    }

    #[test]
    fn known_publication_rejection_withdraws_only_the_successful_exact_epoch() {
        let parent = parent();
        parent.bind_created_root(root()).unwrap();
        let mut calls = 0;
        assert!(
            parent
                .publish_with(|_request| {
                    calls += 1;
                    if calls == 2 {
                        return crate::eventtx::EventTxProjectionEffectV1::Rejected(
                            -abi::errno::EPERM,
                        );
                    }
                    crate::eventtx::EventTxProjectionEffectV1::Complete(Some(
                        abi::eventtx::EventTxProjectionReplyV1 {
                            version: 1,
                            size: 32,
                            capability: grant().request_signal,
                            publication_epoch: 91,
                            ..Default::default()
                        },
                    ))
                })
                .is_err()
        );
        assert_eq!(parent.phase(), ParentPhaseV1::PublicationRejected);
        let mut withdrawn = 0;
        parent
            .withdraw_precommit_with(|request| {
                assert_eq!(request.operation, abi::eventtx::PROJECTION_WITHDRAW_V1);
                assert_eq!(request.publication_epoch, 91);
                assert_eq!({ request.source.res_id }, { grant().request_signal.res_id });
                assert_eq!(request.rights, 2);
                withdrawn += 1;
                crate::eventtx::EventTxProjectionEffectV1::Complete(None)
            })
            .unwrap();
        assert_eq!(withdrawn, 1);
        assert_eq!(parent.phase(), ParentPhaseV1::Withdrawn);
        parent
            .withdraw_precommit_with(|_| panic!("withdrawal replay"))
            .unwrap();
    }
    #[test]
    fn unknown_publication_and_withdrawal_keep_original_custody_and_do_not_replay() {
        let parent = parent();
        parent.bind_created_root(root()).unwrap();
        assert!(
            parent
                .publish_with(|_| crate::eventtx::EventTxProjectionEffectV1::Unknown {
                    status: -abi::errno::EIO,
                    reply: Default::default()
                })
                .is_err()
        );
        assert!(
            parent
                .withdraw_precommit_with(|_| panic!("unknown publication recovery"))
                .is_err()
        );
        let parent = super::tests::parent();
        publish(&parent);
        assert!(
            parent
                .withdraw_precommit_with(|_| crate::eventtx::EventTxProjectionEffectV1::Rejected(
                    -abi::errno::EBUSY
                ))
                .is_err()
        );
        assert_eq!(parent.phase(), ParentPhaseV1::Quarantined);
        assert!(
            parent
                .withdraw_precommit_with(|_| panic!("failed withdrawal replay"))
                .is_err()
        );
    }
    fn grant() -> InputLifecycleGrantV1 {
        InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: 1,
            target_pid: 2,
            request_signal: crate::cap::Capability {
                res_id: 0xd0000011,
                rights: 2,
                mac: 3,
            },
            completion_read: crate::cap::Capability {
                res_id: 0xd0000012,
                rights: 1,
                mac: 4,
            },
            binding_set_digest: abi::proof::Digest256::from_bytes([7; 32]),
            ..Default::default()
        }
    }
    fn reply(count: u64) -> EventTxObserveReplyV1 {
        EventTxObserveReplyV1 {
            version: 1,
            size: 112,
            capability: grant().completion_read,
            resource_incarnation: 7,
            publication_epoch: 9,
            stats: abi::eventtx::EventTxStatsV1 {
                version: 1,
                event_id: 0x12,
                owner_pid: 1,
                target_pid: 1,
                rate: 1,
                burst: 1,
                tokens: 1,
                active_events: 1,
                signals_total: count,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    #[test]
    fn exact_parent_completion_is_required_after_one_local_stop_signal() {
        let child = ChildInputLifecycleV1::new();
        child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
        assert_eq!(child.completion_evidence(), None);
        assert!(
            child
                .poll_completion_with(|_| panic!("poll before stop"))
                .is_err()
        );
        child
            .request_after_local_retirement_with(|cap| {
                assert_eq!(*cap, grant().request_signal);
                assert_eq!(child.phase(), ChildPhaseV1::SignalPending);
                Ok(())
            })
            .unwrap();
        assert!(
            child
                .request_after_local_retirement_with(|_| panic!("signal replay"))
                .is_err()
        );
        assert!(!child.poll_completion_with(|_| Ok(reply(0))).unwrap());
        assert!(child.poll_completion_with(|_| Ok(reply(1))).unwrap());
        assert_eq!(
            child.completion_evidence(),
            Some((grant(), reply(0), reply(1)))
        );
        assert!(
            child
                .poll_completion_with(|_| panic!("completion replay"))
                .unwrap()
        );
    }
    #[test]
    fn stale_baseline_wrong_source_epoch_and_extra_ack_are_quarantined() {
        let child = ChildInputLifecycleV1::new();
        assert!(child.arm_with(grant(), |_| Ok(reply(1))).is_err());
        assert_eq!(child.phase(), ChildPhaseV1::Quarantined);
        for bad in [
            EventTxObserveReplyV1 {
                publication_epoch: 10,
                ..reply(1)
            },
            EventTxObserveReplyV1 {
                resource_incarnation: 8,
                ..reply(1)
            },
            EventTxObserveReplyV1 {
                stats: abi::eventtx::EventTxStatsV1 {
                    owner_pid: 3,
                    target_pid: 3,
                    ..reply(1).stats
                },
                ..reply(1)
            },
            reply(2),
        ] {
            let child = ChildInputLifecycleV1::new();
            child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
            child
                .request_after_local_retirement_with(|_| Ok(()))
                .unwrap();
            assert!(child.poll_completion_with(|_| Ok(bad)).is_err());
            assert_eq!(child.phase(), ChildPhaseV1::Quarantined);
        }
    }
    #[test]
    fn observed_poll_names_the_refusing_check_with_the_values_it_compared() {
        use ChildPollFailureKindV1 as K;
        let stopped = || {
            let child = ChildInputLifecycleV1::new();
            child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
            child
                .request_after_local_retirement_with(|_| Ok(()))
                .unwrap();
            child
        };
        let cases = [
            (
                EventTxObserveReplyV1 {
                    flags: 1,
                    ..reply(1)
                },
                K::NonCanonical,
            ),
            (
                EventTxObserveReplyV1 {
                    resource_incarnation: 8,
                    ..reply(1)
                },
                K::Incarnation,
            ),
            (
                EventTxObserveReplyV1 {
                    publication_epoch: 10,
                    ..reply(1)
                },
                K::Epoch,
            ),
            (
                EventTxObserveReplyV1 {
                    stats: abi::eventtx::EventTxStatsV1 {
                        owner_pid: 3,
                        target_pid: 3,
                        ..reply(1).stats
                    },
                    ..reply(1)
                },
                K::Owner,
            ),
            (reply(2), K::SignalCount),
        ];
        for (bad, kind) in cases {
            let child = stopped();
            let calls = std::cell::Cell::new(0);
            let failure = child
                .poll_completion_observed_with(|_| {
                    calls.set(calls.get() + 1);
                    Ok(bad)
                })
                .unwrap_err();
            assert_eq!(calls.get(), 1);
            assert_eq!(failure.kind, kind);
            assert_eq!(failure.phase_before, ChildPhaseV1::AwaitCompletion);
            assert_eq!(failure.phase_after, ChildPhaseV1::Quarantined);
            assert_eq!(failure.grantor_pid, Some(1));
            assert_eq!(failure.baseline, Some(reply(0)));
            assert_eq!(failure.reply, Some(bad));
            assert_eq!(child.phase(), ChildPhaseV1::Quarantined);
        }
        let child = stopped();
        let failure = child
            .poll_completion_observed_with(|_| Err(crate::Error::PermissionDenied))
            .unwrap_err();
        assert_eq!(failure.kind, K::Observe(crate::Error::PermissionDenied));
        assert_eq!(failure.reply, None);
        assert_eq!(failure.phase_after, ChildPhaseV1::Quarantined);
        // A refused poll is not replayed: the next one names the phase.
        let failure = child
            .poll_completion_observed_with(|_| panic!("observe replay"))
            .unwrap_err();
        assert_eq!(failure.kind, K::Phase);
        assert_eq!(failure.phase_before, ChildPhaseV1::Quarantined);
        // The plain wrapper keeps the original single error value.
        let child = stopped();
        assert_eq!(
            child.poll_completion_with(|_| Ok(reply(2))),
            Err(crate::Error::PermissionDenied)
        );
        // Pending and completion are not failures.
        let child = stopped();
        assert_eq!(
            child.poll_completion_observed_with(|_| Ok(reply(0))),
            Ok(false)
        );
        assert_eq!(child.phase(), ChildPhaseV1::AwaitCompletion);
        assert_eq!(
            child.poll_completion_observed_with(|_| Ok(reply(1))),
            Ok(true)
        );
        for code in 1..=8 {
            assert_eq!(ChildPhaseV1::from_code(code).unwrap().code(), code);
        }
        assert_eq!(ChildPhaseV1::from_code(0), None);
        assert_eq!(ChildPhaseV1::from_code(9), None);
    }
    #[test]
    fn unknown_signal_and_unwind_keep_custody_and_do_not_replay() {
        let child = ChildInputLifecycleV1::new();
        child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
        assert!(
            child
                .request_after_local_retirement_with(|_| Err(crate::Error::IOError))
                .is_err()
        );
        assert!(
            child
                .request_after_local_retirement_with(|_| panic!("failed signal replay"))
                .is_err()
        );
        let child = ChildInputLifecycleV1::new();
        child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            child.request_after_local_retirement_with(|_| panic!("interrupted signal"))
        }));
        assert!(result.is_err());
        assert_eq!(child.phase(), ChildPhaseV1::SignalPending);
        assert!(
            child
                .poll_completion_with(|_| panic!("interrupted signal permits no poll"))
                .is_err()
        );
    }
}
