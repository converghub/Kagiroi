//! The actual runtime registry lends only one member's SpawnEndpoint owner.
//! Output pins and RES custody remain outside its short mutex intervals.

use super::{
    AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1, AarchInitialGenerationIdentityPairV1,
    AarchInitialGenerationRuntimeCustodySlotV1, AarchInitialGenerationRuntimePairPublicationV1,
    aarch_initial_generation_runtime_pair_slot_indices_exact, proc_group_exit_preclaimed_fail_stop,
};
use crate::cap::res_table::{RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResTableError};
#[cfg(not(test))]
mod platform {
    pub(super) use crate::memory::mapping_lease::InitialImageOutputMappingOwnerV1;
    pub(super) use crate::proc::current_pid;
    pub(super) use crate::proc::initial_image::quarantine_open_initial_images_after_endpoint_rotation;
    pub(super) use crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact;
}
#[cfg(test)]
use super::spawn_endpoint_bind_platform as platform;
use crate::proc::initial_spawn_endpoint::InitialSpawnEndpointBindOwnerV1;
use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
use core::sync::atomic::{AtomicU64, Ordering};
use platform::InitialImageOutputMappingOwnerV1;

static NEXT_BIND_NONCE: AtomicU64 = AtomicU64::new(1);

fn with_publication_mut<R>(
    identities: AarchInitialGenerationIdentityPairV1,
    f: impl FnOnce(&mut AarchInitialGenerationRuntimePairPublicationV1) -> R,
) -> Option<R> {
    let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
    let indices = aarch_initial_generation_runtime_pair_slot_indices_exact(&slots, identities)?;
    let AarchInitialGenerationRuntimeCustodySlotV1::Resident(head) = &mut slots[indices[0]] else {
        return None;
    };
    Some(f(head.pair_publication.as_mut()?))
}

#[must_use = "bind finish must release output pins before restoring the member"]
pub(crate) struct AarchInitialSpawnEndpointBindV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    identity: UnpublishedGenerationIdentityV1,
    ordinal: usize,
    output: Option<InitialImageOutputMappingOwnerV1>,
    owner: Option<InitialSpawnEndpointBindOwnerV1<'static, RES_TABLE_SIZE>>,
}

pub(crate) fn begin_current_initial_spawn_endpoint_bind_exact(
    output: InitialImageOutputMappingOwnerV1,
) -> Result<AarchInitialSpawnEndpointBindV1, InitialImageOutputMappingOwnerV1> {
    let found = (|| {
        let pid = platform::current_pid()?;
        let admission = platform::published_execution_generation_admission_for_pid_exact(pid)?;
        if !output.retains_admission_exact(admission) {
            return None;
        }
        let identity = admission.identity();
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        let mut match_pair = None;
        for slot in slots.iter() {
            let AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) = slot else {
                continue;
            };
            if resident.identity == identity {
                if match_pair.replace(resident.pair_member?).is_some() {
                    return None;
                }
            }
        }
        let pair = match_pair?;
        let ordinal = usize::from(pair.ordinal);
        if pair.identities.get(ordinal) != Some(&identity) {
            return None;
        }
        let indices =
            aarch_initial_generation_runtime_pair_slot_indices_exact(&slots, pair.identities)?;
        let AarchInitialGenerationRuntimeCustodySlotV1::Resident(head) = &mut slots[indices[0]]
        else {
            return None;
        };
        let publication = head.pair_publication.as_mut()?;
        if !publication.revalidate_exact() {
            return None;
        }
        let nonce = NEXT_BIND_NONCE
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                if n == 0 { None } else { n.checked_add(1) }
            })
            .ok()?;
        let owner = publication.members[ordinal]
            .spawn_endpoint
            .take_bind_exact(identity, nonce)?;
        Some((pair.identities, identity, ordinal, owner))
    })();
    match found {
        Some((identities, identity, ordinal, owner)) => Ok(AarchInitialSpawnEndpointBindV1 {
            identities,
            identity,
            ordinal,
            owner: Some(owner),
            output: Some(output),
        }),
        None => Err(output),
    }
}

impl AarchInitialSpawnEndpointBindV1 {
    pub(crate) fn rotate_exact(&mut self) -> Result<ResAuthoritySnapshotV1, ResTableError> {
        self.owner
            .as_mut()
            .ok_or(ResTableError::Race)?
            .rotate_exact(platform::quarantine_open_initial_images_after_endpoint_rotation)
    }

    pub(crate) fn copy_exact(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let output = self.output.as_mut().ok_or(())?;
        output.arm_commit()?;
        output.copy_exact(bytes)
    }

    pub(crate) fn finish(mut self, success: bool) {
        self.restore(success);
    }

    fn restore(&mut self, success: bool) {
        // This Drop may acquire MappingLease locks. Never run it under the
        // runtime registry mutex or make the member Ready before it finishes.
        drop(self.output.take());
        let Some(owner) = self.owner.take() else {
            return;
        };
        with_publication_mut(self.identities, |publication| {
            if publication.identities.get(self.ordinal) != Some(&self.identity)
                || publication.members[self.ordinal].identity != self.identity
            {
                core::mem::forget(owner);
                proc_group_exit_preclaimed_fail_stop();
            }
            publication.members[self.ordinal]
                .spawn_endpoint
                .restore_bind_infallible(owner, success);
        })
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    }
}

impl Drop for AarchInitialSpawnEndpointBindV1 {
    fn drop(&mut self) {
        self.restore(false);
    }
}
