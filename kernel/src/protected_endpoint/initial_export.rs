//! One initial-image export, owned by the existing creation transaction.
//! The registry row is correlation data. Actual RES, CapSlot, EventTx and
//! mapping owners stay together; execution uses the existing admission CAS.

use crate::cap::res_table::{
    RES_TABLE, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
    ResDependencyPinV1,
};
use crate::cap::resid::ResId;
use crate::cap::table::CapTableUnpublishedGenerationBindingV1;
use crate::cap::{Capability, make_mac};
use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
use core::mem::ManuallyDrop;

const PROJECTION_KIND: u16 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InitialExportRegistryEntryV1 {
    identity: UnpublishedGenerationIdentityV1,
    creator_pid: u32,
    abort_authority: ResAuthoritySnapshotV1,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
}

#[must_use = "a hidden projection must publish with its bundle or roll back"]
pub(crate) struct InitialImageExportProjectionReservationV1 {
    entry: InitialExportRegistryEntryV1,
    claim: Option<ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>>,
}

impl InitialImageExportProjectionReservationV1 {
    pub(crate) fn prepare(
        binding: &CapTableUnpublishedGenerationBindingV1<'_>,
        creator_pid: u32,
        abort_claim: &ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
    ) -> Result<Self, ()> {
        let identity = binding.identity();
        if !binding.remains_exact_unpublished() || creator_pid == identity.full_pid() {
            return Err(());
        }
        let abort_res = ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, identity.full_pid());
        let abort_authority = abort_claim
            .newly_acquired_authority_exact(abort_res, creator_pid)
            .ok_or(())?;
        let mut registry = super::PROTECTED_ENDPOINT_REGISTRY_V1.lock();
        if registry.initial_export.is_some() {
            return Err(());
        }
        // Share the type-0x08 allocator with kinds 1 and 2. No independent
        // payload namespace and no reuse after an aborted preparation.
        let payload = registry.next_object_payload;
        let next = payload
            .checked_add(1)
            .filter(|next| *next < (1 << 28))
            .ok_or(())?;
        let resource = ResId::try_make(
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            payload,
        )
        .ok_or(())?;
        let claim = RES_TABLE
            .claim_with_publication_custody(resource, identity.full_pid())
            .map_err(|_| ())?;
        let authority = claim
            .newly_acquired_authority_exact(resource, identity.full_pid())
            .ok_or(())?;
        let entry = InitialExportRegistryEntryV1 {
            identity,
            creator_pid,
            abort_authority,
            resource,
            authority,
        };
        registry.initial_export = Some(entry);
        registry.next_object_payload = next;
        Ok(Self {
            entry,
            claim: Some(claim),
        })
    }

    pub(crate) fn generation_identity(&self) -> UnpublishedGenerationIdentityV1 {
        self.entry.identity
    }
    pub(crate) fn capability(&self) -> Capability {
        projection_capability(self.entry.resource)
    }
    pub(crate) fn claim(&self) -> &ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE> {
        self.claim.as_ref().unwrap_or_else(|| fail_stop())
    }
    pub(crate) const fn object_kind(&self) -> u16 {
        PROJECTION_KIND
    }

    pub(crate) fn materialize_hidden_infallible(mut self) -> InitialExportProjectionOwnerV1 {
        if super::PROTECTED_ENDPOINT_REGISTRY_V1.lock().initial_export != Some(self.entry)
            || self
                .claim()
                .newly_acquired_authority_exact(self.entry.resource, self.entry.identity.full_pid())
                != Some(self.entry.authority)
        {
            fail_stop();
        }
        let pin = self
            .claim
            .take()
            .unwrap_or_else(|| fail_stop())
            .complete_publication_with_dependency_pin();
        InitialExportProjectionOwnerV1 {
            entry: self.entry,
            pin: ManuallyDrop::new(pin),
            hidden: true,
        }
    }
}

impl Drop for InitialImageExportProjectionReservationV1 {
    fn drop(&mut self) {
        if self.claim.is_some() {
            remove_registry_entry(self.entry);
            drop(self.claim.take());
        }
    }
}

fn projection_capability(resource: ResId) -> Capability {
    let rights = abi::capability::Rights::R.bits();
    Capability {
        res_id: resource.0,
        rights,
        mac: make_mac(resource.0, rights),
    }
}

fn remove_registry_entry(entry: InitialExportRegistryEntryV1) {
    let mut registry = super::PROTECTED_ENDPOINT_REGISTRY_V1.lock();
    if registry.initial_export != Some(entry) {
        fail_stop();
    }
    registry.initial_export = None;
}

pub(crate) struct InitialExportProjectionOwnerV1 {
    entry: InitialExportRegistryEntryV1,
    pin: ManuallyDrop<ResDependencyPinV1<'static, RES_TABLE_SIZE>>,
    hidden: bool,
}

impl InitialExportProjectionOwnerV1 {
    fn resource_is_current_exact(&self) -> bool {
        self.pin
            .matches_authority_exact(self.entry.resource, self.entry.authority)
    }

    fn resident_exact(&self) -> bool {
        super::PROTECTED_ENDPOINT_REGISTRY_V1.lock().initial_export == Some(self.entry)
            && self.resource_is_current_exact()
    }
}

impl Drop for InitialExportProjectionOwnerV1 {
    fn drop(&mut self) {
        if !self.hidden {
            fail_stop();
        }
        if !self.resident_exact() {
            fail_stop();
        }
        remove_registry_entry(self.entry);
        if self
            .pin
            .release_owned_resource_exact(self.entry.resource, self.entry.identity.full_pid())
            .is_err()
        {
            fail_stop();
        }
    }
}

#[track_caller]
fn fail_stop() -> ! {
    #[cfg(test)]
    panic!("initial-image export custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProtectedEndpointStopReason::InitialExport,
        &[],
    );
}

#[cfg(all(not(test), target_arch = "aarch64"))]
#[path = "initial_export/runtime.rs"]
mod runtime;
#[cfg(all(not(test), target_arch = "aarch64"))]
pub(crate) use runtime::{
    InitialImageExportMemoryExclusionV1, InitialImageExportMemoryReadWitnessV1,
    InitialImageExportPublicationPermitV1, InitialImageExportRetirementPermitV1,
    InitialImageExportRuntimeRetirementV1, PreparedInitialImageExportBundleV1,
    begin_initial_export_retirement, with_initial_export_memory_pair_read,
};
