//! Exact initial-image copyout custody across child creation. Only the short
//! capture and commit intervals hold the global mapping mutexes.

use super::{
    AddressSpaceMutationGuard, MAPPING_LEASE_LIFECYCLE, MAPPING_LEASE_REGISTRY,
    MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1, MappingLeaseExactOutputPageV1,
    MappingLeaseTransientOutputOwnerV1, mapping_lease_terminal_fail_stop,
};
#[cfg(not(test))]
mod platform {
    pub(super) use crate::arch::aarch64::cpu::current_core_id;
    pub(super) use crate::arch::aarch64::paging::{
        observe_user_mapping_for_lease, phys_to_virt, read_ttbr0, ttbr_base,
    };
    pub(super) use crate::arch::aarch64::usermode::context::PinnedUserPageTablesV1;
    pub(super) use crate::proc::current_pid;
    pub(super) use crate::proc::execution_address_identity::proc_execution_address_identity_for_pid;
    pub(super) use crate::proc::unpublished_generation::{
        ExecutionGenerationAdmissionBindingV1, ExecutionGenerationCohortRecordObservationV1,
        current_execution_generation_record_observation_for_pid_exact,
        published_execution_generation_admission_for_pid_exact,
    };
    pub(super) use crate::sched::PreparedExecutionUserAccessReaderV1;
}
#[cfg(test)]
use super::initial_image_output_platform as platform;
use platform::{
    ExecutionGenerationAdmissionBindingV1, ExecutionGenerationCohortRecordObservationV1,
    PinnedUserPageTablesV1, PreparedExecutionUserAccessReaderV1, current_core_id,
    current_execution_generation_record_observation_for_pid_exact, current_pid,
    observe_user_mapping_for_lease, phys_to_virt, proc_execution_address_identity_for_pid,
    published_execution_generation_admission_for_pid_exact, read_ttbr0, ttbr_base,
};

/// The normal usercopy capture supplies all three real owners. Their field
/// order preserves pin -> mapping -> reader release on a failed reservation.
pub(crate) struct InitialImageOutputCaptureV1 {
    pub(crate) pinned_tables: PinnedUserPageTablesV1,
    pub(crate) mapping: AddressSpaceMutationGuard,
    pub(crate) user_access: PreparedExecutionUserAccessReaderV1,
    pub(crate) pid: u32,
    pub(crate) root: u64,
    pub(crate) address_space_incarnation: u64,
    pub(crate) address_revision: u64,
    pub(crate) start: u64,
    pub(crate) len: usize,
}

#[must_use = "release all output custody before child abort or teardown"]
pub(crate) struct InitialImageOutputMappingOwnerV1 {
    mapping_owner: Option<MappingLeaseTransientOutputOwnerV1>,
    pinned_tables: Option<PinnedUserPageTablesV1>,
    user_access: Option<PreparedExecutionUserAccessReaderV1>,
    commit_guard: Option<AddressSpaceMutationGuard>,
    core: usize,
    admission: Option<ExecutionGenerationAdmissionBindingV1>,
    cohort: Option<ExecutionGenerationCohortRecordObservationV1>,
}

impl InitialImageOutputMappingOwnerV1 {
    pub(crate) fn retains_admission_exact(
        &self,
        expected: ExecutionGenerationAdmissionBindingV1,
    ) -> bool {
        self.admission == Some(expected) && self.retained_context_is_exact()
    }

    pub(crate) fn prepare(mut capture: InitialImageOutputCaptureV1) -> Result<Self, ()> {
        // These creation-boundary ABIs fit in two pages even at the last byte of
        // a page. Do not admit an unbounded generic detached usercopy lane.
        if capture.len != core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>()
            && capture.len != core::mem::size_of::<abi::proc::EnvCreateResultV3>()
            && capture.len != core::mem::size_of::<abi::proc::SpawnEndpointLeaseV1>()
        {
            return Err(());
        }
        let core = current_core_id();
        let admission = published_execution_generation_admission_for_pid_exact(capture.pid);
        let cohort = current_execution_generation_record_observation_for_pid_exact(capture.pid);
        if capture.mapping.root != capture.root
            || admission.map(|item| item.identity())
                != cohort.and_then(|record| record.identity_for_pid_exact(capture.pid))
            || cohort.is_some_and(|record| !record.selector_is_current_atomic())
            || current_pid() != Some(capture.pid)
            || ttbr_base(unsafe { read_ttbr0() }) != capture.root
            || capture.pinned_tables.pid() != capture.pid
            || capture.pinned_tables.address_revision() != capture.address_revision
            || !capture.pinned_tables.revalidate()
            || !capture.user_access.matches_exact(
                capture.pid,
                capture.root,
                capture.address_space_incarnation,
                capture.address_revision,
            )
        {
            return Err(());
        }
        let page_size = abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1;
        let first_page = capture.start & !(page_size - 1);
        let last_page = capture
            .start
            .checked_add(capture.len as u64 - 1)
            .ok_or(())?
            & !(page_size - 1);
        let page_count = ((last_page - first_page) / page_size + 1) as usize;
        if page_count > MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1 {
            return Err(());
        }
        let mut pages = [MappingLeaseExactOutputPageV1::new(0, 0, 0, 0);
            MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1];
        for (index, page) in pages[..page_count].iter_mut().enumerate() {
            let va = first_page + index as u64 * page_size;
            let (pa, permissions) = observe_user_mapping_for_lease(capture.root, va).ok_or(())?;
            *page = MappingLeaseExactOutputPageV1::new(index as u32, va, pa, permissions);
        }
        let mapping_owner = capture
            .mapping
            .registry
            .reserve_transient_output_mapping(
                capture.pid,
                capture.root,
                capture.address_space_incarnation,
                capture.address_revision,
                capture.start,
                capture.len as u64,
                &pages[..page_count],
            )
            .map_err(|_| ())?;
        // Publish the exclusion before unlocking. The Proc pin and execution
        // reader remain in this move-only owner throughout child creation.
        drop(capture.mapping);
        Ok(Self {
            mapping_owner: Some(mapping_owner),
            pinned_tables: Some(capture.pinned_tables),
            user_access: Some(capture.user_access),
            commit_guard: None,
            core,
            admission,
            cohort,
        })
    }

    /// Must run before CAP_TABLES is acquired. Ordinary mutation admission
    /// rejects our own output reservation; this private path checks its exact
    /// owner and never grants permission to mutate an arbitrary mapping.
    pub(crate) fn arm_commit(&mut self) -> Result<(), ()> {
        if self.commit_guard.is_some() {
            return Err(());
        }
        let owner = self.mapping_owner.as_ref().ok_or(())?;
        let guard = Self::lock_owner_root(owner.snapshot.root);
        let snapshot = owner.snapshot;
        if !guard.registry.transient_output_owner_matches(owner)
            || guard.registry.mapping_generations_for_root(snapshot.root)
                != Some((snapshot.mapping_generation, snapshot.permission_generation))
            || !self.current_context_is_exact()
            || !self.pages_are_exact()
        {
            return Err(());
        }
        self.commit_guard = Some(guard);
        Ok(())
    }

    fn retained_context_is_exact(&self) -> bool {
        let Some(owner) = self.mapping_owner.as_ref() else {
            return false;
        };
        let s = owner.snapshot;
        current_core_id() == self.core
            && self
                .cohort
                .is_none_or(|record| record.selector_is_current_atomic())
            && current_pid() == Some(s.full_pid)
            && ttbr_base(unsafe { read_ttbr0() }) == s.root
            && self.pinned_tables.as_ref().is_some_and(|pin| {
                pin.pid() == s.full_pid
                    && pin.address_revision() == s.address_revision
                    && pin.revalidate()
            })
            && self.user_access.as_ref().is_some_and(|reader| {
                reader.matches_exact(
                    s.full_pid,
                    s.root,
                    s.address_space_incarnation,
                    s.address_revision,
                )
            })
    }

    fn current_context_is_exact(&self) -> bool {
        let Some(owner) = self.mapping_owner.as_ref() else {
            return false;
        };
        let s = owner.snapshot;
        self.retained_context_is_exact()
            && proc_execution_address_identity_for_pid(s.full_pid).is_some_and(|identity| {
                identity.pid == s.full_pid
                    && ttbr_base(identity.root) == s.root
                    && identity.address_revision == s.address_revision
            })
            && super::execution_address_identity_for_pid(s.full_pid)
                == Some((s.root, s.address_space_incarnation))
            && published_execution_generation_admission_for_pid_exact(s.full_pid) == self.admission
    }

    fn pages_are_exact(&self) -> bool {
        let Some(owner) = self.mapping_owner.as_ref() else {
            return false;
        };
        let s = owner.snapshot;
        s.pages[..usize::from(s.page_count)].iter().all(|page| {
            observe_user_mapping_for_lease(s.root, page.virtual_page_base)
                == Some((page.physical_page_base, page.actual_perms))
        })
    }

    /// No lock acquisition, prefault, or fresh capture is allowed after the
    /// hidden CapSlot reservation. Copy only the recorded physical pages.
    pub(crate) fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
        let owner = self.mapping_owner.as_ref().ok_or(())?;
        let s = owner.snapshot;
        if self.commit_guard.is_none()
            || bytes.len() as u64 != s.exact_len
            || !self.retained_context_is_exact()
        {
            return Err(());
        }
        let page_size = abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1;
        let mut copied = 0usize;
        for page in &s.pages[..usize::from(s.page_count)] {
            if !self.retained_context_is_exact()
                || observe_user_mapping_for_lease(s.root, page.virtual_page_base)
                    != Some((page.physical_page_base, page.actual_perms))
            {
                // A prefix may already have been copied. The caller must
                // still close the hidden publication and abort/quarantine.
                return Err(());
            }
            let offset = (s.exact_start + copied as u64 - page.virtual_page_base) as usize;
            let chunk = core::cmp::min(bytes.len() - copied, page_size as usize - offset);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr().add(copied),
                    phys_to_virt(page.physical_page_base + offset as u64),
                    chunk,
                );
            }
            copied += chunk;
        }
        if copied == bytes.len() && self.retained_context_is_exact() {
            Ok(())
        } else {
            Err(())
        }
    }

    fn lock_owner_root(root: u64) -> AddressSpaceMutationGuard {
        let lifecycle = MAPPING_LEASE_LIFECYCLE.lock();
        let registry = MAPPING_LEASE_REGISTRY.lock();
        AddressSpaceMutationGuard {
            _lifecycle: lifecycle,
            registry,
            root,
        }
    }

    fn quarantine_and_fail_stop(
        &mut self,
        mut guard: AddressSpaceMutationGuard,
        owner: MappingLeaseTransientOutputOwnerV1,
    ) -> ! {
        let _quarantined = guard.registry.quarantine_transient_output_owner_loss(owner);
        core::mem::forget(self.pinned_tables.take());
        core::mem::forget(self.user_access.take());
        core::mem::forget(guard);
        mapping_lease_terminal_fail_stop();
    }
}

impl Drop for InitialImageOutputMappingOwnerV1 {
    fn drop(&mut self) {
        let Some(owner) = self.mapping_owner.take() else {
            mapping_lease_terminal_fail_stop();
        };
        let mut guard = self
            .commit_guard
            .take()
            .unwrap_or_else(|| Self::lock_owner_root(owner.snapshot.root));
        // Release uses the saved owner, including when current admission was
        // lost. Copy eligibility is deliberately not a cleanup prerequisite.
        if current_core_id() != self.core
            || !self.user_access.as_ref().is_some_and(|reader| {
                reader.matches_exact(
                    owner.snapshot.full_pid,
                    owner.snapshot.root,
                    owner.snapshot.address_space_incarnation,
                    owner.snapshot.address_revision,
                )
            })
            || !guard.registry.transient_output_owner_matches(&owner)
            || !self.pinned_tables.as_ref().is_some_and(|pin| {
                pin.pid() == owner.snapshot.full_pid
                    && pin.address_revision() == owner.snapshot.address_revision
                    && pin.revalidate()
            })
        {
            self.quarantine_and_fail_stop(guard, owner);
        }
        let Some(pin) = self.pinned_tables.take() else {
            self.quarantine_and_fail_stop(guard, owner);
        };
        if let Err(pin) = pin.release_exact() {
            self.pinned_tables = Some(pin);
            self.quarantine_and_fail_stop(guard, owner);
        }
        if let Err((_error, owner)) = guard.registry.release_transient_output_mapping(owner) {
            // Fail-stop retains the actual lifetime pins; test unwinding must
            // not turn invariant loss into a successful release either.
            self.quarantine_and_fail_stop(guard, owner);
        }
        drop(guard);
        drop(self.user_access.take());
    }
}
