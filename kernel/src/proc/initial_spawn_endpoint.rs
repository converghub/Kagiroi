//! Member-local SpawnEndpoint custody. The boot origin chooses the exact
//! member; neither PID numbering nor a generic resource claim grants it.

use super::unpublished_generation::{
    ExecutionGenerationAdmissionBindingV1, UnpublishedGenerationIdentityV1,
};
use crate::cap::res_table::{
    ResAuthoritySnapshotV1, ResHiddenPublishedClaimCustodyV1, ResPinnedRotationOutcomeV1,
    ResPinnedRotationPublicationV1, ResTable, ResTableError,
};
use crate::cap::resid::ResId;

enum State<'a, const N: usize> {
    Unassigned,
    Owned {
        claim: ResHiddenPublishedClaimCustodyV1<'a, N>,
        visible: bool,
        unknown: bool,
    },
    Binding {
        nonce: u64,
        authority: ResAuthoritySnapshotV1,
    },
    Exhausted(ResAuthoritySnapshotV1),
}

pub(crate) struct InitialSpawnEndpointMemberV1<'a, const N: usize> {
    expected: Option<UnpublishedGenerationIdentityV1>,
    state: State<'a, N>,
}

impl<'a, const N: usize> InitialSpawnEndpointMemberV1<'a, N> {
    pub(crate) const fn unassigned() -> Self {
        Self {
            expected: None,
            state: State::Unassigned,
        }
    }

    pub(crate) fn prepare_exact(
        table: &'a ResTable<N>,
        identity: UnpublishedGenerationIdentityV1,
    ) -> Result<Self, ()> {
        let res = ResId::try_make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, identity.full_pid())
            .ok_or(())?;
        let claim = table
            .claim_with_publication_custody(res, identity.full_pid())
            .map_err(|_| ())?;
        let authority = claim
            .newly_acquired_authority_exact(res, identity.full_pid())
            .ok_or(())?;
        let claim = claim
            .complete_hidden_publication_exact(res, identity.full_pid(), authority)
            .map_err(|_| ())?;
        Ok(Self {
            expected: Some(identity),
            state: State::Owned {
                claim,
                visible: false,
                unknown: false,
            },
        })
    }

    pub(crate) fn custody_is_exact(&self, identity: UnpublishedGenerationIdentityV1) -> bool {
        if self.expected.is_none() {
            return matches!(self.state, State::Unassigned);
        }
        if self.expected != Some(identity) {
            return false;
        }
        match &self.state {
            State::Unassigned => false,
            State::Owned { claim, .. } => {
                claim.owner() == identity.full_pid()
                    && Some(claim.resource())
                        == ResId::try_make(
                            abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                            identity.full_pid(),
                        )
                    && claim.retained_custody_is_exact()
            }
            State::Binding { nonce, authority } => {
                *nonce != 0 && authority.meta.owner == identity.full_pid()
            }
            State::Exhausted(authority) => {
                authority.meta.owner == 0 && authority.meta.generation == 0
            }
        }
    }

    pub(crate) fn enter_visible_infallible(
        &mut self,
        admission: ExecutionGenerationAdmissionBindingV1,
    ) {
        if !self.custody_is_exact(admission.identity()) {
            fail_stop();
        }
        match &mut self.state {
            State::Unassigned => {}
            State::Owned {
                claim,
                visible,
                unknown: false,
            } if !*visible => {
                claim.enter_visible_retained_ownership_infallible(admission);
                *visible = true;
            }
            _ => fail_stop(),
        }
    }

    pub(crate) fn take_bind_exact(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        nonce: u64,
    ) -> Option<InitialSpawnEndpointBindOwnerV1<'a, N>> {
        if nonce == 0 || self.expected != Some(identity) || !self.custody_is_exact(identity) {
            return None;
        }
        let State::Owned {
            claim,
            visible: true,
            unknown: false,
        } = &self.state
        else {
            return None;
        };
        let authority = claim.authority();
        let State::Owned { claim, .. } =
            core::mem::replace(&mut self.state, State::Binding { nonce, authority })
        else {
            fail_stop()
        };
        Some(InitialSpawnEndpointBindOwnerV1 {
            identity,
            nonce,
            original: authority,
            claim: Some(claim),
            publication: None,
            exhausted: None,
            effect_started: false,
        })
    }

    /// The architecture adapter releases output custody before calling this.
    /// Only atomic RES publication occurs while its runtime mutex is held.
    pub(crate) fn restore_bind_infallible(
        &mut self,
        mut bind: InitialSpawnEndpointBindOwnerV1<'a, N>,
        success: bool,
    ) {
        if self.expected != Some(bind.identity)
            || !matches!(self.state, State::Binding { nonce, authority }
                if nonce == bind.nonce && authority == bind.original)
            || (success
                && (!bind.effect_started || bind.publication.is_none() || bind.exhausted.is_some()))
        {
            core::mem::forget(bind);
            fail_stop();
        }
        self.state = if let Some(authority) = bind.exhausted {
            drop(bind.claim.take()); // Already disarmed by the exact RES transition.
            State::Exhausted(authority)
        } else {
            State::Owned {
                claim: bind.claim.take().unwrap_or_else(|| fail_stop()),
                visible: true,
                unknown: bind.effect_started && !success,
            }
        };
        if let Some(publication) = bind.publication.take() {
            publication.finish_infallible();
        }
        if !self.custody_is_exact(bind.identity) {
            fail_stop();
        }
    }

    #[cfg(test)]
    pub(crate) fn binding_in_flight(&self) -> bool {
        matches!(self.state, State::Binding { .. })
    }
}

#[must_use = "return the exact bind owner after releasing all output custody"]
pub(crate) struct InitialSpawnEndpointBindOwnerV1<'a, const N: usize> {
    identity: UnpublishedGenerationIdentityV1,
    nonce: u64,
    original: ResAuthoritySnapshotV1,
    claim: Option<ResHiddenPublishedClaimCustodyV1<'a, N>>,
    publication: Option<ResPinnedRotationPublicationV1<'a, N>>,
    exhausted: Option<ResAuthoritySnapshotV1>,
    effect_started: bool,
}

impl<const N: usize> InitialSpawnEndpointBindOwnerV1<'_, N> {
    pub(crate) fn rotate_exact(
        &mut self,
        quarantine: impl FnOnce(u32, u64),
    ) -> Result<ResAuthoritySnapshotV1, ResTableError> {
        if self.effect_started || self.publication.is_some() {
            return Err(ResTableError::Locked);
        }
        let rotation = self
            .claim
            .as_mut()
            .ok_or(ResTableError::Race)?
            .begin_visible_rotation_exact(self.original)?;
        self.effect_started = true;
        quarantine(
            self.identity.full_pid(),
            u64::from(self.original.meta.generation),
        );
        match rotation.commit() {
            ResPinnedRotationOutcomeV1::Rotated(authority, publication) => {
                self.publication = Some(publication);
                Ok(authority)
            }
            ResPinnedRotationOutcomeV1::RetiredExhausted(authority, publication) => {
                self.publication = Some(publication);
                self.exhausted = Some(authority);
                Err(ResTableError::GenerationExhausted)
            }
        }
    }
}

#[cold]
#[track_caller]
fn fail_stop() -> ! {
    #[cfg(test)]
    panic!("initial SpawnEndpoint custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::InitialSpawnEndpoint,
        &[],
    );
}
