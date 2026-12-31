//! Same-fullPID replacement preparation. This owns only a reversible runtime
//! reservation and unpublished storage; it cannot publish an image by itself.

use super::*;
use crate::arch::aarch64::paging;
use crate::proc::execution_address_identity::{
    ProcExecutionAddressIdentityV1, pin_proc_execution_address_identity_exact,
};
use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
use abi::image_replacement_observer::PreparationSiteV2;
use core::sync::atomic::{AtomicU64, Ordering};

static REPLACEMENT_RESERVATION_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// The running image a replacement starts from: its PID, root, address
/// revision and address-space incarnation, as the Kernel's tables name them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RunningImageIdentityV1 {
    pid: u32,
    root: u64,
    address_revision: u64,
    incarnation: u64,
}

impl RunningImageIdentityV1 {
    /// The caller's own running image, read from the address identity and
    /// the mapping registry; `None` while they disagree.
    fn current(pid: u32) -> Option<Self> {
        let address =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)?;
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)?;
        (address.pid == pid && address.root == root && incarnation != 0).then_some(Self {
            pid,
            root,
            address_revision: address.address_revision,
            incarnation,
        })
    }
}

#[must_use = "release the exact request reservation only after new storage is gone"]
struct ImageReplacementReservationV1 {
    identity: UnpublishedGenerationIdentityV1,
    address: ProcExecutionAddressIdentityV1,
    incarnation: u64,
    nonce: u64,
    members: Option<crate::memory::mapping_lease::RootMemberExclusionV1>,
    armed: bool,
}

impl ImageReplacementReservationV1 {
    /// The running image of `observed.pid` with exactly that root, address
    /// revision and incarnation, while it is the only member of its root.
    fn reserve_running(
        observed: RunningImageIdentityV1,
        site: &core::cell::Cell<PreparationSiteV2>,
    ) -> Result<Self, ProcError> {
        let address = ProcExecutionAddressIdentityV1 {
            pid: observed.pid,
            root: observed.root,
            address_revision: observed.address_revision,
        };
        site.set(PreparationSiteV2::Address);
        let pin = pin_proc_execution_address_identity_exact(address).ok_or(ProcError::Busy)?;
        site.set(PreparationSiteV2::OldMemoryIdentity);
        if crate::memory::mapping_lease::execution_address_identity_for_pid(observed.pid)
            != Some((observed.root, observed.incarnation))
        {
            return Err(ProcError::Busy);
        }
        site.set(PreparationSiteV2::ExecutionAccess);
        let members = crate::memory::mapping_lease::prepare_single_root_member_exclusion(
            observed.pid,
            observed.root,
            observed.incarnation,
        )
        .map_err(|_| ProcError::Busy)?;
        site.set(PreparationSiteV2::ReplacementBind);
        let nonce = REPLACEMENT_RESERVATION_SEQUENCE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| ProcError::Busy)?;
        site.set(PreparationSiteV2::Resident);
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            slots.iter_mut().find(|slot| {
                matches!(slot,
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)
                    if resident.identity.full_pid() == observed.pid)
            })
        else {
            return Err(ProcError::Busy);
        };
        if resident.identity.root() != observed.root
            || !resident.publication_receipt_exact()
            || resident.image_replacement_nonce.is_some()
            || !pin.revalidate()
        {
            return Err(ProcError::Busy);
        }
        let identity = resident.identity;
        resident.image_replacement_nonce = Some(nonce);
        drop(slots);
        drop(pin);
        Ok(Self {
            identity,
            address,
            incarnation: observed.incarnation,
            nonce,
            members: Some(members),
            armed: true,
        })
    }

    fn revalidate(&self) -> bool {
        if !self.armed
            || self.members.is_none()
            || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.identity.full_pid(),
            ) != Some(self.address)
        {
            return false;
        }
        let slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        slots.iter().any(|slot| {
            matches!(slot,
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)
                if resident.identity == self.identity
                    && resident.image_replacement_nonce == Some(self.nonce)
                    && resident.publication_receipt.as_ref().is_some_and(
                        AarchPublishedInitialGenerationRuntimeCustodyV1::revalidate_exact))
        })
    }
}

impl Drop for ImageReplacementReservationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            slots.iter_mut().find(|slot| {
                matches!(slot,
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)
                    if resident.identity == self.identity)
            })
        else {
            core::mem::forget(slots);
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.image_replacement_nonce != Some(self.nonce) {
            core::mem::forget(slots);
            proc_group_exit_preclaimed_fail_stop();
        }
        resident.image_replacement_nonce = None;
        drop(slots);
        // Last: pending participants must not enter while cancellation still
        // owns a new hierarchy or its exact runtime marker.
        drop(self.members.take());
        self.armed = false;
    }
}

pub(crate) struct SharedImageReservationV1 {
    /// None for the caller's own swap.
    observed: RunningImageIdentityV1,
    source: crate::sched::execution_clone_origin::ImageExecutionSourceV1,
    membership: crate::memory::mapping_lease::SharedMemberDepartureV1,
    new_mapping: Option<crate::memory::mapping_lease::SharedMemberNewMappingV1>,
}

impl SharedImageReservationV1 {
    pub(crate) fn poll_member_identity(
        &self,
    ) -> core::task::Poll<
        Option<(
            UnpublishedGenerationIdentityV1,
            ProcExecutionAddressIdentityV1,
        )>,
    > {
        let Some(identity) = self.current_member_identity() else {
            return core::task::Poll::Ready(None);
        };
        self.membership
            .poll_current()
            .map(|ok| ok.then_some(identity))
    }

    fn current_member_identity(
        &self,
    ) -> Option<(
        UnpublishedGenerationIdentityV1,
        ProcExecutionAddressIdentityV1,
    )> {
        let old = self.observed;
        let address =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                old.pid,
            )?;
        if address.root != old.root
            || address.address_revision != old.address_revision
            || !self.source.current(old.pid, old.root, old.incarnation)
        {
            return None;
        }
        Some((
            UnpublishedGenerationIdentityV1::try_new(
                old.pid,
                old.root,
                self.source.root_generation(),
                u64::from(old.pid),
            )?,
            address,
        ))
    }
}

enum ImageSourceReservationV1 {
    Owned(ImageReplacementReservationV1),
    Shared(SharedImageReservationV1),
}

impl ImageSourceReservationV1 {
    /// A vfork child's departure from the address space it shares.
    fn reserve_shared(
        observed: RunningImageIdentityV1,
        source: crate::sched::execution_clone_origin::ImageExecutionSourceV1,
        site: &core::cell::Cell<PreparationSiteV2>,
    ) -> Result<SharedImageReservationV1, ProcError> {
        let crate::sched::execution_clone_origin::ImageExecutionSourceV1::Shared {
            child,
            parent,
            ..
        } = source
        else {
            return Err(ProcError::Busy);
        };
        site.set(PreparationSiteV2::ExecutionAccess);
        let membership = crate::memory::mapping_lease::reserve_shared_member_image(
            child,
            parent,
            observed.root,
            observed.incarnation,
        )
        .map_err(|_| ProcError::Busy)?;
        Ok(SharedImageReservationV1 {
            observed,
            source,
            membership,
            new_mapping: None,
        })
    }

    fn revalidate(&self) -> bool {
        match self {
            Self::Owned(reservation) => reservation.revalidate(),
            Self::Shared(reservation) => {
                let observed = reservation.observed;
                reservation.source.current(observed.pid,observed.root,observed.incarnation) &&
                    crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(observed.pid)
                       .is_some_and(|addr| addr.root == observed.root && addr.address_revision == observed.address_revision) &&
                    reservation.membership.is_current()
            }
        }
    }

    fn owned(&self) -> Option<&ImageReplacementReservationV1> {
        match self {
            Self::Owned(r) => Some(r),
            Self::Shared(_) => None,
        }
    }

    fn owned_mut(&mut self) -> Option<&mut ImageReplacementReservationV1> {
        match self {
            Self::Owned(r) => Some(r),
            Self::Shared(_) => None,
        }
    }
}

/// What the running image of an own swap was (DESIGN-EXEC-1210).
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnSwapSourceV1 {
    pub(crate) old_root: u64,
    pub(crate) old_root_generation: u64,
    /// The parent a vfork child (the Shared path) releases at the swap.
    pub(crate) vfork_parent: Option<u32>,
}

/// Why an own swap was not reserved. Nothing changed in any case.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OwnSwapRefusalV1 {
    /// A lock or an identity was momentarily unavailable.
    Retry,
    /// Another thread or CLONE_VM member shares the address space, or the
    /// caller is neither an owned image nor a vfork child.
    Shared,
    /// The stage is not a finished, unreserved own image.
    State,
}

/// Long-lived across EL0: no CPU-affine writer, lifecycle lock or
/// spin::MutexGuard is retained. All map/write operations target owned new
/// storage. Drop destroys new mappings/tables before reopening the old root.
#[must_use = "commit this request's new image or discard it before waking the old image"]
pub(crate) struct AarchPreparedImageReplacementV1 {
    reservation: Option<ImageSourceReservationV1>,
    tables: Option<paging::UnpublishedUserPageTablesOwnerV1>,
    builder: Option<crate::memory::arch::AarchImageReplacementMemoryBuilderV1>,
    memory: Option<crate::memory::arch::AarchUnpublishedForkMemoryV1>,
    identity: UnpublishedGenerationIdentityV1,
    waitset_quiescence: Option<crate::sched::waitset::WaitsetImageQuiescenceV1>,
}

impl AarchPreparedImageReplacementV1 {
    /// The caller's own image of `pid` (DESIGN-EXEC-1210): unpublished
    /// storage only. Nothing here reserves or reads the running image; its
    /// builder is admitted by the own-image table, and the swap takes the
    /// running image's reservation itself.
    pub(crate) fn prepare_own(pid: u32) -> Result<Self, ProcError> {
        let tables = unsafe { paging::alloc_user_pagetables() }.ok_or(ProcError::TableFull)?;
        let identity = UnpublishedGenerationIdentityV1::try_new(
            pid,
            tables.tables().l0_phys,
            tables
                .root_generation()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            u64::from(pid),
        )
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        Ok(Self {
            reservation: None,
            tables: Some(tables),
            builder: Some(crate::memory::arch::AarchImageReplacementMemoryBuilderV1::new(identity)),
            memory: None,
            identity,
            waitset_quiescence: None,
        })
    }

    /// The process this image replaces the image of.
    pub(crate) fn subject(&self) -> u32 {
        self.identity.full_pid()
    }

    /// The caller's own swap (DESIGN-EXEC-1210), first step: reserve the
    /// running image this finished own image replaces, as the broker path
    /// does but from the Kernel's own identity of the caller (no origin, no
    /// request). Nothing here changes the running image, and
    /// `release_own_swap` returns the stage to its unreserved state.
    pub(crate) fn reserve_own_swap(&mut self) -> Result<OwnSwapSourceV1, OwnSwapRefusalV1> {
        use crate::sched::execution_clone_origin::ImageExecutionSourceV1;
        if self.reservation.is_some()
            || self.waitset_quiescence.is_some()
            || self.memory.is_none()
            || self.builder.is_some()
        {
            return Err(OwnSwapRefusalV1::State);
        }
        let pid = self.identity.full_pid();
        let observed = RunningImageIdentityV1::current(pid).ok_or(OwnSwapRefusalV1::Retry)?;
        let source = ImageExecutionSourceV1::capture(pid, observed.root, observed.incarnation)
            .ok_or(OwnSwapRefusalV1::Shared)?;
        let site = core::cell::Cell::new(PreparationSiteV2::Operation);
        let (reservation, old_root_generation, vfork_parent) = match source {
            ImageExecutionSourceV1::Owned(_) => {
                // Threads or another CLONE_VM member: no retry can win.
                if crate::memory::mapping_lease::root_shared_with_another_member(pid, observed.root)
                    != Some(false)
                {
                    return Err(OwnSwapRefusalV1::Shared);
                }
                let owned = ImageReplacementReservationV1::reserve_running(observed, &site)
                    .map_err(|_| OwnSwapRefusalV1::Retry)?;
                let generation = owned.identity.root_generation();
                (ImageSourceReservationV1::Owned(owned), generation, None)
            }
            ImageExecutionSourceV1::Shared { parent, .. } => {
                let mut shared = ImageSourceReservationV1::reserve_shared(observed, source, &site)
                    .map_err(|_| OwnSwapRefusalV1::Retry)?;
                // The shared member is first reserved at the swap.
                let tables = self.tables.as_ref().ok_or(OwnSwapRefusalV1::State)?;
                shared.new_mapping = Some(
                    shared
                        .membership
                        .prepare_new_mapping(tables, self.identity)
                        .map_err(|_| OwnSwapRefusalV1::Retry)?,
                );
                (
                    ImageSourceReservationV1::Shared(shared),
                    source.root_generation(),
                    Some(parent),
                )
            }
        };
        if !source.current(pid, observed.root, observed.incarnation) || !reservation.revalidate() {
            return Err(OwnSwapRefusalV1::Retry);
        }
        self.reservation = Some(reservation);
        Ok(OwnSwapSourceV1 {
            old_root: observed.root,
            old_root_generation,
            vfork_parent,
        })
    }

    /// Undo `reserve_own_swap` (and a quiescence poll) after a swap that
    /// did not reach the selector: the stage is an unreserved own image.
    pub(crate) fn release_own_swap(&mut self) {
        // As Drop: the waitset gate before the reservation.
        drop(self.waitset_quiescence.take());
        drop(self.reservation.take());
    }

    /// Poll before Linux/architecture writers. This only borrows the real
    /// reserved resident and closes waitset admission; no CPU-affine guard
    /// survives a return to the consumer. Pending retains this same stage.
    pub(crate) fn poll_commit_quiescence(&mut self) -> Result<bool, ProcError> {
        let reservation = self.reservation.as_ref().ok_or(ProcError::Busy)?;
        if !reservation.revalidate() {
            return Err(ProcError::Busy);
        }
        if let ImageSourceReservationV1::Shared(shared) = reservation {
            if self.waitset_quiescence.is_none() {
                use crate::proc::unpublished_generation::SharedMemberImageBindingV1;
                let core::task::Poll::Ready(member) =
                    SharedMemberImageBindingV1::from_reservation(shared, self.identity)
                else {
                    return Ok(false);
                };
                let member = member.ok_or(ProcError::Busy)?;
                let wait =
                    crate::sched::waitset::WaitsetCohortGenerationCustodyV1::from_shared_member(
                        &member,
                    );
                self.waitset_quiescence = Some(
                    wait.begin_image_replacement_quiescence()
                        .map_err(|_| ProcError::Busy)?,
                );
            }
            return self
                .waitset_quiescence
                .as_mut()
                .unwrap()
                .poll_ready()
                .map_err(|_| ProcError::Busy);
        }
        let reservation = reservation.owned().ok_or(ProcError::Busy)?;
        if self.waitset_quiescence.is_none() {
            let Some(slots) = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.try_lock() else {
                return Ok(false);
            };
            let resident = slots
                .iter()
                .find_map(|slot| match slot {
                    AarchInitialGenerationRuntimeCustodySlotV1::Resident(r)
                        if r.identity == reservation.identity
                            && r.image_replacement_nonce == Some(reservation.nonce) =>
                    {
                        Some(r)
                    }
                    _ => None,
                })
                .ok_or(ProcError::Busy)?;
            let old = resident
                .publication_receipt
                .as_ref()
                .filter(|old| old.revalidate_exact())
                .ok_or(ProcError::Busy)?;
            let waitset = &old.runtime.as_ref().ok_or(ProcError::Busy)?.waitset;
            self.waitset_quiescence = Some(
                waitset
                    .begin_image_replacement_quiescence()
                    .map_err(|_| ProcError::Busy)?,
            );
            drop(slots);
        }
        self.waitset_quiescence
            .as_mut()
            .unwrap()
            .poll_ready()
            .map_err(|_| ProcError::Busy)
    }

    /// The operation ticket exclusively owns these unpublished pages. Neither
    /// this view nor the batch can install a mapping into a live address space.
    pub(crate) fn with_staging_batch(
        &mut self,
        apply: impl FnOnce(AarchImageStagingBatchV1<'_>) -> Result<(), isize>,
    ) -> Result<(), isize> {
        if !self.staging_reservation_valid() {
            return Err(-abi::errno::EBUSY);
        }
        apply(AarchImageStagingBatchV1 { image: self })?;
        // An exit or cancellation may race the private work. Only an exact
        // reservation may acknowledge it. The transport also checks the ticket
        // on return, and finish/commit have their own admission checks.
        if !self.staging_reservation_valid() {
            return Err(-abi::errno::EBUSY);
        }
        Ok(())
    }

    fn staging_reservation_valid(&self) -> bool {
        self.reservation.is_none()
    }

    pub(crate) fn prepare_leaf_mappings(
        &mut self,
        entry: u64,
        stack: u64,
        site: &core::cell::Cell<PreparationSiteV2>,
    ) -> Result<(), isize> {
        site.set(PreparationSiteV2::ImagePrecondition);
        if !self.staging_reservation_valid() || self.memory.is_some() {
            return Err(abi::errno::EBUSY);
        }
        self.builder
            .as_ref()
            .ok_or(abi::errno::EBUSY)?
            .validate_entry_stack(entry, stack)?;
        let builder = self.builder.take().ok_or(abi::errno::EBUSY)?;
        let tables = self.tables.as_mut().ok_or(abi::errno::EBUSY)?;
        site.set(PreparationSiteV2::Mapping);
        let memory = builder.finish(tables)?;
        self.memory = Some(memory);
        site.set(PreparationSiteV2::BootInfo);
        crate::memory::proc_mem::copy_bootinfo_for_image_replacement_exact(
            self.identity.full_pid(),
            tables,
        )?;
        Ok(())
    }
}

/// A non-escaping view of a single ticket's private builder. It has no access
/// to publication, commit, or the predecessor's page tables through its API.
pub(crate) struct AarchImageStagingBatchV1<'a> {
    image: &'a mut AarchPreparedImageReplacementV1,
}

impl AarchImageStagingBatchV1<'_> {
    pub(crate) fn stage_page_with_prefix(
        &mut self,
        va: u64,
        permissions: u32,
        prefix: &[u8],
    ) -> Result<(), isize> {
        #[cfg(feature = "image-fill-diagnostic")]
        if !self.image.staging_reservation_valid() {
            return Err(abi::errno::EBUSY);
        }
        self.image
            .builder
            .as_mut()
            .ok_or(abi::errno::EBUSY)?
            .stage_page_with_prefix(va, permissions, prefix)
    }

    pub(crate) fn stage_zero_range(&mut self, address: u64, len: u64) -> Result<(), isize> {
        #[cfg(feature = "image-fill-diagnostic")]
        if !self.image.staging_reservation_valid() {
            return Err(abi::errno::EBUSY);
        }
        self.image
            .builder
            .as_mut()
            .ok_or(abi::errno::EBUSY)?
            .stage_zero_range(address, len)
    }

    pub(crate) fn stage_file_range(
        &mut self,
        range: &abi::rootfs::InitialImageFileRangeV1,
        file: &'static [u8],
    ) -> Result<(), isize> {
        #[cfg(feature = "image-fill-diagnostic")]
        if !self.image.staging_reservation_valid() {
            return Err(abi::errno::EBUSY);
        }
        self.image
            .builder
            .as_mut()
            .ok_or(abi::errno::EBUSY)?
            .stage_file_range(range, file)
    }

    pub(crate) fn fill(&mut self, va: u64, bytes: &[u8]) -> Result<(), isize> {
        self.image
            .builder
            .as_mut()
            .ok_or(abi::errno::EBUSY)?
            .fill(va, bytes)
    }
}

impl Drop for AarchPreparedImageReplacementV1 {
    fn drop(&mut self) {
        drop(self.builder.take());
        if let Some(memory) = self.memory.take() {
            memory.rollback_before_selector_infallible(
                self.tables
                    .as_mut()
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            );
        }
        if let Some(tables) = self.tables.take() {
            reclaim_unpublished_user_page_tables_or_fail_stop(tables);
        }
        // Before publication is taken, abort may drop a pending phase gate.
        // Once taken it lives in domains through actual old-resident restore.
        drop(self.waitset_quiescence.take());
        drop(self.reservation.take());
    }
}

include!("aarch64_image_replacement_frontier.rs");
