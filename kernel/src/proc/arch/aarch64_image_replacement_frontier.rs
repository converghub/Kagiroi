// Exact same-PID resource exchange. Long-lived staging has ended before this
// module acquires any CPU-affine writer or registry mutex.
use crate::proc::unpublished_generation as image_generation;
use abi::image_replacement_observer::PreparationSiteV2 as RejectionSite;
use core::cell::Cell;

enum ImageArchitecturePreparationErrorV1 {
    ContextContended,
    ProcTableContended,
    CapTableContended,
    CreationIntroductionsActive,
    SchedulerOperationActive,
    MappingContended,
    Rejected(ProcError),
}
impl From<ProcError> for ImageArchitecturePreparationErrorV1 {
    fn from(error: ProcError) -> Self {
        Self::Rejected(error)
    }
}

enum ImageRollbackDispositionV1 {
    Abort,
    RetainStaging,
}

/// A deferred result returns the original image owner after every temporary
/// architecture writer has been released. It is not an instruction to retry
/// an effect or permission to use a different request/selector.
pub(crate) enum AarchImageCommitOutcomeV1 {
    Committed(AarchCommittedImageReplacementV1),
    Deferred(AarchPreparedImageReplacementV1),
}

/// A prepared personality payload participates in the same selector boundary.
/// Its owner stays with the caller; these hooks neither grant root authority
/// nor release the target's held context/scheduler writers.
pub(crate) trait ImageReplacementPayloadV1 {
    fn preflight_before_selector(
        &self,
        config: &crate::sched::config::PreparedConfigImageReplacementV1,
    ) -> Result<(), ProcError>;
    fn materialize_hidden_infallible(&mut self);
}

enum ImageDomainTransferV1<O, P> {
    Old(O),
    Prepared(P),
    Empty,
}
impl<O, P> ImageDomainTransferV1<O, P> {
    fn prepare(&mut self, prepare: impl FnOnce(O) -> Result<P, O>) -> Result<(), ProcError> {
        self.prepare_with(|old| prepare(old).map_err(|old| (old, ProcError::Busy)))
    }
    fn prepare_with<E>(&mut self, prepare: impl FnOnce(O) -> Result<P, (O, E)>) -> Result<(), E> {
        let Self::Old(old) = core::mem::replace(self, Self::Empty) else {
            proc_group_exit_preclaimed_fail_stop();
        };
        match prepare(old) {
            Ok(prepared) => {
                *self = Self::Prepared(prepared);
                Ok(())
            }
            Err((old, reason)) => {
                *self = Self::Old(old);
                Err(reason)
            }
        }
    }
    fn prepared(&self) -> &P {
        if let Self::Prepared(p) = self {
            p
        } else {
            proc_group_exit_preclaimed_fail_stop()
        }
    }
    fn prepared_mut(&mut self) -> &mut P {
        if let Self::Prepared(p) = self {
            p
        } else {
            proc_group_exit_preclaimed_fail_stop()
        }
    }
    fn rollback_keep_writer(&mut self, rollback: impl FnOnce(&mut P) -> O) -> O {
        match self {
            Self::Prepared(prepared) => rollback(prepared),
            Self::Old(_) => {
                let Self::Old(old) = core::mem::replace(self, Self::Empty) else {
                    unreachable!()
                };
                old
            }
            Self::Empty => proc_group_exit_preclaimed_fail_stop(),
        }
    }
    fn rollback(self, rollback: impl FnOnce(P) -> O) -> O {
        match self {
            Self::Old(old) => old,
            Self::Prepared(prepared) => rollback(prepared),
            Self::Empty => proc_group_exit_preclaimed_fail_stop(),
        }
    }
}

type ImageContextTransferV1 = ImageDomainTransferV1<
    crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
    crate::arch::aarch64::usermode::context::PreparedAarchImageContextReplacementV1,
>;
type ImageConfigTransferV1 = ImageDomainTransferV1<
    crate::sched::config::ConfigCohortGenerationCustodyV1,
    crate::sched::config::PreparedConfigImageReplacementV1,
>;
type ImageWaitsetTransferV1 = ImageDomainTransferV1<
    crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    crate::sched::waitset::PreparedWaitsetImageReplacementV1,
>;
type ImageCapTransferV1 = ImageDomainTransferV1<
    crate::cap::table::CapTableCohortGenerationCustodyV1,
    crate::cap::table::PreparedCapTableImageReplacementV1,
>;
type ImageSchedulerTransferV1 = ImageDomainTransferV1<
    crate::sched::arch::AarchPidStateCohortCustodyV1,
    crate::sched::arch::PreparedAarchPidStateImageReplacementV1,
>;
type ImageAddressTransferV1 = ImageDomainTransferV1<
    crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    crate::proc::execution_address_identity::PreparedProcImageAddressReplacementV1,
>;
type ImageCreationTransferV1 = ImageDomainTransferV1<
    crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    crate::sched::execution_retirement::PreparedCreationAdmissionImageReplacementV1,
>;
type ImageMappingTransferV1 = ImageDomainTransferV1<
    crate::memory::mapping_lease::PublishedUnpublishedPidAttachV1,
    crate::memory::mapping_lease::PreparedImageMappingReplacementV1,
>;

struct ImageRuntimeTransfersV1 {
    context: ImageContextTransferV1,
    config: ImageConfigTransferV1,
    waitset: ImageWaitsetTransferV1,
    cap: ImageCapTransferV1,
    scheduler: ImageSchedulerTransferV1,
    address: ImageAddressTransferV1,
    creation: ImageCreationTransferV1,
    waitset_quiescence: Option<crate::sched::waitset::WaitsetImageQuiescenceV1>,
}
impl ImageRuntimeTransfersV1 {
    fn shared(member:&image_generation::SharedMemberImageBindingV1<'_>,wait:crate::sched::waitset::WaitsetImageQuiescenceV1) -> Self {
        Self {
            context:ImageDomainTransferV1::Old(crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1::from_shared_member(member)),
            config:ImageDomainTransferV1::Old(crate::sched::config::ConfigCohortGenerationCustodyV1::from_shared_member(member)),
            waitset:ImageDomainTransferV1::Old(crate::sched::waitset::WaitsetCohortGenerationCustodyV1::from_shared_member(member)),
            cap:ImageDomainTransferV1::Old(crate::cap::table::CapTableCohortGenerationCustodyV1::from_shared_member(member)),
            scheduler:ImageDomainTransferV1::Old(crate::sched::arch::AarchPidStateCohortCustodyV1::from_shared_member(member)),
            address:ImageDomainTransferV1::Old(crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1::from_shared_member(member)),
            creation:ImageDomainTransferV1::Old(crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1::from_shared_member(member)),
            waitset_quiescence:Some(wait),
        }
    }

    fn cancel_shared(mut self) {
        drop(self.cap.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.creation.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.address.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.context.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.config.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.waitset.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        drop(self.scheduler.rollback_keep_writer(|p|p.rollback_owner_before_selector()));
        self.release_writers();
    }
    fn take_old(
        old: &mut AarchPublishedInitialGenerationRuntimeCustodyV1,
        quiescence: crate::sched::waitset::WaitsetImageQuiescenceV1,
    ) -> Self {
        let runtime = old
            .runtime
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        Self {
            context: ImageDomainTransferV1::Old(runtime.context),
            config: ImageDomainTransferV1::Old(runtime.config),
            waitset: ImageDomainTransferV1::Old(runtime.waitset),
            cap: ImageDomainTransferV1::Old(runtime.cap_table),
            scheduler: ImageDomainTransferV1::Old(runtime.scheduler),
            address: ImageDomainTransferV1::Old(
                old.address_identity
                    .take()
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            ),
            creation: ImageDomainTransferV1::Old(
                old.creation_admission
                    .take()
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            ),
            waitset_quiescence: Some(quiescence),
        }
    }
    fn prepare(
        &mut self,
        proof: &image_generation::ImageRuntimeBindingV1<'_>,
        entry: u64,
        stack: u64,
        site: &Cell<RejectionSite>,
        preparation_rejection: &Cell<
            Option<abi::image_replacement_observer::PreparationRejectionDetailV4>,
        >,
    ) -> Result<(), ImageArchitecturePreparationErrorV1> {
        site.set(RejectionSite::Context);
        self.context.prepare_with(|owner| {
            owner.prepare_image_replacement(proof, entry, stack).map_err(|(old, error)| {
                let reason = if error.is_contended() {
                    ImageArchitecturePreparationErrorV1::ContextContended
                } else {
                    ImageArchitecturePreparationErrorV1::Rejected(ProcError::Busy)
                };
                (old, reason)
            })
        })?;
        site.set(RejectionSite::Address);
        self.address
            .prepare(|owner| owner.prepare_image_replacement(proof))?;
        site.set(RejectionSite::Config);
        self.config
            .prepare(|owner| owner.prepare_image_replacement(proof))?;
        site.set(RejectionSite::Waitset);
        let quiescence = self
            .waitset_quiescence
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let retained_quiescence = &mut self.waitset_quiescence;
        self.waitset.prepare(|owner| {
            owner.prepare_image_replacement(proof, quiescence).map_err(
                |(owner, quiescence, rejected)| {
                    *retained_quiescence = Some(quiescence);
                    preparation_rejection.set(Some(
                        abi::image_replacement_observer::PreparationRejectionDetailV4::Waitset(
                            rejected,
                        ),
                    ));
                    owner
                },
            )
        })?;
        site.set(RejectionSite::Scheduler);
        self.scheduler.prepare_with(|owner| {
            owner
                .prepare_image_replacement(proof)
                .map_err(|(old, error)| {
                    let reason = match error {
                        crate::sched::arch::PidStateImagePrepareError::OperationInFlight => {
                            ImageArchitecturePreparationErrorV1::SchedulerOperationActive
                        }
                        crate::sched::arch::PidStateImagePrepareError::IdentityMismatch => {
                            ImageArchitecturePreparationErrorV1::Rejected(ProcError::Busy)
                        }
                    };
                    (old, reason)
                })
        })?;
        site.set(RejectionSite::Creation);
        self.creation.prepare_with(|owner| {
            owner
                .prepare_image_replacement(proof)
                .map_err(|(owner, rejected)| {
                    // Only the real core outcome after successful phase restoration
                    // can retain staging. The diagnostic record grants no authority.
                    let reason = if rejected.active_introductions_restored() {
                        ImageArchitecturePreparationErrorV1::CreationIntroductionsActive
                    } else {
                        ImageArchitecturePreparationErrorV1::Rejected(ProcError::Busy)
                    };
                    preparation_rejection.set(Some(
                        abi::image_replacement_observer::PreparationRejectionDetailV4::Creation(
                            rejected.observation(),
                        ),
                    ));
                    (owner, reason)
                })
        })?;
        // Last among global domain mutexes: CAP_TABLES must not be reacquired
        // by an aggregate revalidation while this prepared owner retains it.
        site.set(RejectionSite::Capabilities);
        self.cap.prepare_with(|owner| {
            owner
                .prepare_image_replacement(proof)
                .map_err(|(old, error)| {
                    use crate::cap::table::CapTableImagePrepareError;
                    let reason = match error {
                        CapTableImagePrepareError::WriterContended => {
                            ImageArchitecturePreparationErrorV1::CapTableContended
                        }
                        CapTableImagePrepareError::IdentityMismatch => {
                            ImageArchitecturePreparationErrorV1::Rejected(ProcError::Busy)
                        }
                    };
                    (old, reason)
                })
        })?;
        let new = proof.identities_exact().ok_or(ProcError::Busy)?.1;
        if self.context.prepared().new_identity_exact() != new
            || self.address.prepared().new_identity_exact() != new
            || self.config.prepared().new_identity_exact() != new
            || self.waitset.prepared().new_identity_exact() != new
            || self.scheduler.prepared().new_identity_exact() != new
            || self.creation.prepared().new_identity_exact() != new
            || self.cap.prepared().new_identity_exact() != new
        {
            return Err(ProcError::Busy.into());
        }
        Ok(())
    }
    fn materialize(&mut self) {
        self.context.prepared_mut().materialize_hidden_infallible();
        self.address.prepared_mut().materialize_hidden_infallible();
        self.config.prepared_mut().materialize_hidden_infallible();
        self.waitset.prepared_mut().materialize_hidden_infallible();
        self.scheduler
            .prepared_mut()
            .materialize_hidden_infallible();
        self.creation.prepared_mut().materialize_hidden_infallible();
        self.cap.prepared_mut().materialize_hidden_infallible();
    }
    fn commit_owners(
        &mut self,
    ) -> (
        AarchRuntimeGenerationCohortCustodiesV1,
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    ) {
        (
            AarchRuntimeGenerationCohortCustodiesV1 {
                context: self
                    .context
                    .prepared_mut()
                    .commit_owner_after_selector_infallible(),
                config: self
                    .config
                    .prepared_mut()
                    .commit_owner_after_selector_infallible(),
                waitset: self
                    .waitset
                    .prepared_mut()
                    .commit_owner_after_selector_infallible(),
                cap_table: self
                    .cap
                    .prepared_mut()
                    .commit_owner_after_selector_infallible(),
                scheduler: self
                    .scheduler
                    .prepared_mut()
                    .commit_owner_after_selector_infallible(),
            },
            self.address
                .prepared_mut()
                .commit_owner_after_selector_infallible(),
            self.creation
                .prepared_mut()
                .commit_owner_after_selector_infallible(),
        )
    }
    fn rollback_keep_writers(&mut self, old: &mut AarchPublishedInitialGenerationRuntimeCustodyV1) {
        let cap_table = self
            .cap
            .rollback_keep_writer(|p| p.rollback_owner_before_selector());
        old.creation_admission = Some(
            self.creation
                .rollback_keep_writer(|p| p.rollback_owner_before_selector()),
        );
        old.address_identity = Some(
            self.address
                .rollback_keep_writer(|p| p.rollback_owner_before_selector()),
        );
        let context = self
            .context
            .rollback_keep_writer(|p| p.rollback_owner_before_selector());
        let config = self
            .config
            .rollback_keep_writer(|p| p.rollback_owner_before_selector());
        let waitset = self
            .waitset
            .rollback_keep_writer(|p| p.rollback_owner_before_selector());
        let scheduler = self
            .scheduler
            .rollback_keep_writer(|p| p.rollback_owner_before_selector());
        old.runtime = Some(AarchRuntimeGenerationCohortCustodiesV1 {
            context,
            config,
            waitset,
            cap_table,
            scheduler,
        });
    }
    fn release_writers(self) {
        let Self {
            context,
            config,
            waitset,
            cap,
            scheduler,
            address,
            creation,
            waitset_quiescence,
        } = self;
        drop(cap);
        drop(creation);
        drop(config);
        drop(waitset);
        drop(waitset_quiescence);
        drop(context);
        drop(address);
        drop(scheduler);
    }
}

/// Sealed actual resource aggregate. Copied input/plan metadata never creates
/// these owners: it starts from the retained publication and released origin.
pub(crate) struct AarchImageReplacementResourcesV1 {
    identity: UnpublishedGenerationIdentityV1,
    stage: Option<AarchPreparedImageReplacementV1>,
    old: Option<AarchPublishedInitialGenerationRuntimeCustodyV1>,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    slot: usize,
    domains: Option<ImageRuntimeTransfersV1>,
    mapping: Option<ImageMappingTransferV1>,
    bootinfo: Option<paging::UnpublishedBootInfoSealOwnerV1>,
    new_access: Option<crate::sched::PreparedExecutionUserAccessRootRegistrationV1>,
    exclusive: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
    memory: Option<crate::memory::proc_mem::AarchPreparedImageMemoryReplacementV1>,
    proc_table: Option<MutexGuard<'static, ProcTable>>,
    previous_entry: ProcEntry,
    next_entry: ProcEntry,
    page_transfer: Option<paging::PreparedUnpublishedUserPageTablesTransferV1>,
    entry: u64,
    stack: u64,
    hidden: bool,
    visible: bool,
    terminal: bool,
}
struct RolledBackImageResourcesV1 {
    old: AarchPublishedInitialGenerationRuntimeCustodyV1,
    slots: MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>,
    slot: usize,
    reservation: ImageReplacementReservationV1,
    retained_stage: Option<AarchPreparedImageReplacementV1>,
    // Abort's new image, destroyed only after every writer below is released.
    discarded_stage: Option<AarchPreparedImageReplacementV1>,
    domains: Option<ImageRuntimeTransfersV1>,
    exclusive: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
}
impl RolledBackImageResourcesV1 {
    fn restore(
        self,
        authority: image_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) {
        if let Some(stage) = self.restore_inner(authority) {
            core::mem::forget(stage);
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn restore_staging(
        self,
        authority: image_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) -> AarchPreparedImageReplacementV1 {
        self.restore_inner(authority)
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
    }

    fn restore_inner(
        mut self,
        authority: image_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) -> Option<AarchPreparedImageReplacementV1> {
        if self.old.retirement_authority.is_some() || authority.identities() != [self.old.identity]
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.old.retirement_authority = Some(authority);
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            self.slots.get_mut(self.slot)
        else {
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.identity != self.old.identity
            || resident.publication_receipt.is_some()
            || resident.image_replacement_nonce != Some(self.reservation.nonce)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        resident.publication_receipt = Some(self.old);
        drop(self.slots);
        if let Some(domains) = self.domains.take() {
            domains.release_writers();
        }
        drop(self.exclusive.take());
        if let Some(mut stage) = self.retained_stage.take() {
            if self.discarded_stage.is_some()
                || stage.reservation.is_some()
                || stage.waitset_quiescence.is_some()
                || stage.tables.is_none()
                || stage.memory.is_none()
                || stage.builder.is_some()
            {
                core::mem::forget(stage);
                core::mem::forget(self.discarded_stage.take());
                core::mem::forget(self.reservation);
                proc_group_exit_preclaimed_fail_stop();
            }
            // Only the original non-CPU-affine lifetime custody crosses EL0.
            // A later poll reacquires waitset quiescence for the same request.
            stage.reservation = Some(ImageSourceReservationV1::Owned(self.reservation));
            return Some(stage);
        }
        // Abort destroys the new image only here. Its descriptor/allocator
        // rollback acquires MappingLease (lifecycle -> registry), ProcMem and
        // allocator locks, which the canonical order places before the domain
        // writers (CAP_TABLES, USER_CONTEXTS, ...), the resident slot guard and
        // the old exclusive gate released above. This reservation still
        // excludes the old participants until the new hierarchy is gone.
        let Some(stage) = self.discarded_stage.take() else {
            core::mem::forget(self.reservation);
            proc_group_exit_preclaimed_fail_stop();
        };
        if stage.reservation.is_some() {
            core::mem::forget(stage);
            core::mem::forget(self.reservation);
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(stage);
        // Its original abort clears only this nonce; participants reopen last.
        drop(self.reservation);
        None
    }
}

impl AarchImageReplacementResourcesV1 {
    fn prepare_architecture(
        &mut self,
        proof: &image_generation::ImageReplacementPredecessorBindingV1<'_>,
        site: &Cell<RejectionSite>,
        preparation_rejection: &Cell<
            Option<abi::image_replacement_observer::PreparationRejectionDetailV4>,
        >,
    ) -> Result<(), ImageArchitecturePreparationErrorV1> {
        let (old_identity, new_identity) = proof.identities_exact().ok_or(ProcError::Busy)?;
        let stage = self.stage.as_mut().ok_or(ProcError::Busy)?;
        let reservation = stage.reservation.as_ref().and_then(ImageSourceReservationV1::owned).ok_or(ProcError::Busy)?;
        let old_address = reservation.address;
        let old_incarnation = reservation.incarnation;
        if self.identity != new_identity || reservation.identity != old_identity {
            return Err(ProcError::Busy.into());
        }
        site.set(RejectionSite::ExecutionAccess);
        // A reader of the caller's memory holds this briefly: an own swap
        // keeps its image and asks for a retry (DESIGN-EXEC-1210).
        self.exclusive = Some(
            crate::sched::prepare_execution_user_access_exclusive(
                old_identity.full_pid(),
                old_identity.root(),
                old_incarnation,
                old_address.address_revision,
            )
            .map_err(|_| ImageArchitecturePreparationErrorV1::MappingContended)?,
        );
        let domains = self.domains.as_mut().ok_or(ProcError::Busy)?;
        domains.prepare(&image_generation::ImageRuntimeBindingV1::Published(proof), self.entry, self.stack, site, preparation_rejection)?;
        site.set(RejectionSite::RequestWait);
        if !domains.waitset.prepared().validates_own_swap() {
            return Err(ProcError::Busy.into());
        }
        site.set(RejectionSite::ProcEntry);
        let old_entry = {
            let table = PROC_TABLE
                .try_lock()
                .ok_or(ImageArchitecturePreparationErrorV1::ProcTableContended)?;
            table
                .cohort_retirement_entry_exact(old_identity)
                .ok_or(ProcError::Busy)?
        };
        let old_tables = paging::UserPageTables {
            l0_phys: old_entry.cr3_phys,
            l2_low_phys: old_entry.l2_low_phys,
            l2_userhi_phys: old_entry.l2_userhi_phys,
            l2_userhi13_phys: old_entry.l2_userhi13_phys,
            l2_private_phys: old_entry.l2_private_phys,
        };
        site.set(RejectionSite::MutationContext);
        let context = unsafe {
            paging::AddressSpaceMutationContext::from_image_replacement_writer_unchecked(
                old_tables,
                old_identity.full_pid(),
                domains.address.prepared(),
            )
        }
        .ok_or(ProcError::Busy)?;
        let tables = stage.tables.as_ref().ok_or(ProcError::Busy)?;
        let bootinfo = self.bootinfo.as_ref().ok_or(ProcError::Busy)?;
        let t = tables.tables();
        site.set(RejectionSite::Mapping);
        self.mapping
            .as_mut()
            .ok_or(ProcError::Busy)?
            .prepare_with(|owner| {
                owner
                    .prepare_image_replacement(
                        proof,
                        tables,
                        bootinfo,
                        reservation
                            .members
                            .as_ref()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        crate::memory::mapping_lease::AddressSpaceIdentity {
                            root: t.l0_phys,
                            arch_context: crate::memory::mapping_lease::AddressSpaceIdentity::aarch_context(t.l2_low_phys, t.l2_userhi_phys, t.l2_userhi13_phys, t.l2_private_phys),
                        },
                    )
                    .map_err(|(error, owner)| {
                        use crate::memory::mapping_lease::ImageMappingPrepareError;
                        let reason = match error {
                            ImageMappingPrepareError::RegistryContended
                            | ImageMappingPrepareError::IdentityReadersActive => {
                                ImageArchitecturePreparationErrorV1::MappingContended
                            }
                            ImageMappingPrepareError::Rejected(_) => {
                                ImageArchitecturePreparationErrorV1::Rejected(ProcError::Busy)
                            }
                        };
                        (owner, reason)
                    })
            })?;
        let mapping = self.mapping.as_ref().ok_or(ProcError::Busy)?.prepared();
        if mapping.new_identity_exact() != new_identity {
            return Err(ProcError::Busy.into());
        }
        site.set(RejectionSite::NewExecutionAccess);
        self.new_access = Some(
            crate::sched::prepare_unpublished_execution_user_access_root_registration_exact(
                new_identity,
                mapping.address_space_incarnation(),
            )
            .map_err(|_| ProcError::Busy)?,
        );
        site.set(RejectionSite::OldMemory);
        let memory = stage.memory.take().ok_or(ProcError::Busy)?;
        let prepared_memory = mapping
            .with_old_image_mutation_authority(
                self.exclusive.as_ref().unwrap(),
                old_address.address_revision,
                |mutation| unsafe {
                    crate::memory::proc_mem::AarchPreparedImageMemoryReplacementV1::prepare(
                        memory,
                        proof,
                        context,
                        old_incarnation,
                        mutation,
                        site,
                    )
                },
            )
            .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
        match prepared_memory {
            Ok(memory) => {
                let exact = memory.new_identity_exact() == new_identity;
                self.memory = Some(memory);
                if !exact {
                    return Err(ProcError::Busy.into());
                }
            }
            Err((_, memory)) => {
                stage.memory = Some(memory);
                return Err(ProcError::Busy.into());
            }
        }
        site.set(RejectionSite::ProcEntry);
        let table = PROC_TABLE
            .try_lock()
            .ok_or(ImageArchitecturePreparationErrorV1::ProcTableContended)?;
        if table.cohort_retirement_entry_exact(old_identity) != Some(old_entry)
            || proof.identities_exact() != Some((old_identity, new_identity))
        {
            return Err(ProcError::Busy.into());
        }
        self.previous_entry = old_entry;
        self.next_entry = ProcEntry {
            cr3_phys: t.l0_phys,
            entry: self.entry,
            stack: self.stack,
            l2_low_phys: t.l2_low_phys,
            l2_userhi_phys: t.l2_userhi_phys,
            l2_userhi13_phys: t.l2_userhi13_phys,
            l2_private_phys: t.l2_private_phys,
            ..old_entry
        };
        // creation_root is a bound root, not a creator/PID/phase field.
        if self.next_entry.creation_root == old_identity.root() {
            self.next_entry.creation_root = new_identity.root();
        }
        self.proc_table = Some(table);
        Ok(())
    }
    fn materialize(&mut self) {
        if self.hidden || self.visible || self.terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
        let stage = self.stage.as_mut().unwrap();
        let mut tables = stage.tables.take().unwrap();
        if tables
            .reattach_bootinfo_seal_owner(self.bootinfo.take().unwrap())
            .is_err()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let planned = self
            .domains
            .as_ref()
            .unwrap()
            .address
            .prepared()
            .planned_identity();
        self.page_transfer = Some(
            tables
                .prepare_proc_transfer(planned)
                .unwrap_or_else(|tables| {
                    core::mem::forget(tables);
                    proc_group_exit_preclaimed_fail_stop()
                }),
        );
        self.mapping
            .as_mut()
            .unwrap()
            .prepared_mut()
            .materialize_hidden_infallible();
        self.domains.as_mut().unwrap().materialize();
        self.memory
            .as_mut()
            .unwrap()
            .materialize_hidden_infallible();
        let slot =
            &mut self.proc_table.as_mut().unwrap().slots[pid_index(self.identity.full_pid())];
        if slot.entry != self.previous_entry
            || slot.cohort_identity != Some(stage.reservation.as_ref().unwrap().owned().unwrap().identity)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        slot.entry = self.next_entry;
        slot.cohort_identity = Some(self.identity);
        self.hidden = true;
    }
    fn rollback(self) -> RolledBackImageResourcesV1 {
        self.rollback_to(ImageRollbackDispositionV1::Abort)
    }

    fn rollback_to(
        mut self,
        destination: ImageRollbackDispositionV1,
    ) -> RolledBackImageResourcesV1 {
        if self.visible || self.terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
        if matches!(destination, ImageRollbackDispositionV1::RetainStaging) && self.hidden {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut stage = self.stage.take().unwrap();
        if self.hidden {
            let slot =
                &mut self.proc_table.as_mut().unwrap().slots[pid_index(self.identity.full_pid())];
            slot.entry = self.previous_entry;
            slot.cohort_identity = Some(stage.reservation.as_ref().unwrap().owned().unwrap().identity);
        }
        drop(self.proc_table.take());
        if let Some(memory) = self.memory.take() {
            stage.memory = Some(memory.rollback_before_selector());
        }
        drop(self.new_access.take());
        let mut old = self.old.take().unwrap();
        old.mapping_lease = Some(
            self.mapping
                .take()
                .unwrap()
                .rollback(|p| p.rollback_before_selector()),
        );
        self.domains
            .as_mut()
            .unwrap()
            .rollback_keep_writers(&mut old);
        if let Some(transfer) = self.page_transfer.take() {
            stage.tables = Some(transfer.rollback_before_publication_infallible());
        }
        if let Some(bootinfo) = self.bootinfo.take() {
            if stage
                .tables
                .as_mut()
                .unwrap()
                .reattach_bootinfo_seal_owner(bootinfo)
                .is_err()
            {
                proc_group_exit_preclaimed_fail_stop();
            }
        }
        let ImageSourceReservationV1::Owned(reservation) = stage.reservation.take().unwrap() else { proc_group_exit_preclaimed_fail_stop() };
        // Never destroy the new image here: rollback_keep_writers has just
        // restored every domain owner while retaining its writer, and this
        // aggregate still holds the resident slot guard and old exclusive
        // gate. restore_inner destroys an aborted image after releasing them.
        let (retained_stage, discarded_stage) = match destination {
            ImageRollbackDispositionV1::Abort => (None, Some(stage)),
            ImageRollbackDispositionV1::RetainStaging => (Some(stage), None),
        };
        let result = RolledBackImageResourcesV1 {
            old,
            slots: self.slots.take().unwrap(),
            slot: self.slot,
            reservation,
            retained_stage,
            discarded_stage,
            domains: self.domains.take(),
            exclusive: self.exclusive.take(),
        };
        self.terminal = true;
        result
    }
    fn finish(
        mut self,
        receipt: image_generation::GenericCohortCommitReceiptV1<1>,
        new_authority: image_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
        retired: image_generation::RetiredExecutionImageV1,
    ) -> AarchCommittedImageReplacementV1 {
        if !self.visible
            || !self.hidden
            || self.terminal
            || receipt.admissions()[0].identity() != self.identity
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let stage = self.stage.as_mut().unwrap();
        let reservation = stage.reservation.as_mut().unwrap().owned_mut().unwrap();
        let old_identity = reservation.identity;
        let old_incarnation = reservation.incarnation;
        let old_revision = reservation.address.address_revision;
        let domains = self.domains.as_mut().unwrap();
        let planned = domains.address.prepared().planned_identity();
        let (runtime, address, creation) = domains.commit_owners();
        if runtime.context.identity() != self.identity
            || runtime.config.identity() != self.identity
            || runtime.waitset.identity() != self.identity
            || runtime.cap_table.identity() != self.identity
            || runtime.scheduler.identity() != self.identity
            || address.generation_identity() != self.identity
            || creation.identity() != self.identity
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mapping = self.mapping.as_mut().unwrap().prepared_mut();
        let new_incarnation = mapping.address_space_incarnation();
        let (new_mapping, old_mapping) = mapping.commit_owner_after_selector_infallible();
        if old_mapping.old_identity_exact() != old_identity {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.memory
            .as_mut()
            .unwrap()
            .commit_owner_after_selector_infallible(
                self.page_transfer.as_ref().unwrap().owner_ref(),
            );
        let new_access = self
            .new_access
            .take()
            .unwrap()
            .finish_runtime_handoff_infallible();
        let new_publication = AarchPublishedInitialGenerationRuntimeCustodyV1 {
            identity: self.identity,
            commit_receipt: receipt,
            mapping_lease: Some(new_mapping),
            execution_user_access: Some(new_access),
            retirement_authority: Some(new_authority),
            retirement_permits: None,
            runtime: Some(runtime),
            address_identity: Some(address),
            creation_admission: Some(creation),
            root_member_retirement: None,
        };
        let slots = self.slots.as_mut().unwrap();
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            slots.get_mut(self.slot)
        else {
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.identity != old_identity
            || resident.image_replacement_nonce != Some(reservation.nonce)
            || resident.publication_receipt.is_some()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        resident.identity = self.identity;
        resident.publication_receipt = Some(new_publication);
        resident.image_replacement_nonce = None;
        self.page_transfer
            .take()
            .unwrap()
            .commit_after_proc_identity_publication_infallible(planned);
        // Actual origin/member custody remains continuous while the target's
        // scheduler slot and every return writer still exclude execution.
        let member_retirement = reservation
            .members
            .take()
            .unwrap()
            .into_retirement_exact(old_identity.root(), old_incarnation)
            .unwrap_or_else(|owner| {
                core::mem::forget(owner);
                proc_group_exit_preclaimed_fail_stop()
            });
        reservation.armed = false;
        // The slots stay held until the old permits re-take the cohort gate
        // below: this finish holds the domain writers (CAP_TABLES,
        // USER_CONTEXTS) while it waits for the gate, and an exit or a
        // publication takes the slots before the gate, CTX and CAP.
        drop(self.proc_table.take());
        self.memory
            .as_mut()
            .unwrap()
            .release_record_guard_after_selector_infallible();
        let terminal = self.memory.take().unwrap().retire_old_memory_infallible(
            self.mapping.as_ref().unwrap().prepared(),
            &old_mapping,
            &retired,
            self.exclusive.as_ref().unwrap(),
            old_revision,
        );
        // Release only the old gate. The successor registration is distinct.
        drop(self.exclusive.take());
        let mut old = self.old.take().unwrap();
        old.execution_user_access
            .take()
            .unwrap()
            .begin_replaced_image_teardown_exact(&retired)
            .unwrap_or_else(|(_, owner)| {
                core::mem::forget(owner);
                proc_group_exit_preclaimed_fail_stop()
            });
        // The domain writers (CAP_TABLES, USER_CONTEXTS, ...) stay held until
        // release_target_infallible, so the old image finishes under the
        // Registry this prepared mapping retained and MappingLease is never
        // re-locked behind them.
        let Some(ImageDomainTransferV1::Prepared(prepared_mapping)) = self.mapping.take() else {
            proc_group_exit_preclaimed_fail_stop();
        };
        prepared_mapping
            .finish_retired_old_image_and_release(old_mapping, &retired, &terminal)
            .unwrap_or_else(|(_, owner)| {
                core::mem::forget(owner);
                proc_group_exit_preclaimed_fail_stop()
            });
        retired.finish_after_old_image_teardown_infallible();
        drop(self.slots.take());
        drop(member_retirement);
        drop(old);
        let values = AarchImageSwapValuesV1 {
            old_root: old_identity.root(),
            new_root: self.identity.root(),
            old_incarnation,
            new_incarnation,
        };
        self.terminal = true;
        AarchCommittedImageReplacementV1 {
            values,
            domains: self.domains.take(),
            _owner_local: core::marker::PhantomData,
        }
    }
}
impl image_generation::ExecutionGenerationBootInfoSealCustodyV1
    for AarchImageReplacementResourcesV1
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if self.identity != identity || self.hidden || self.visible {
            return None;
        }
        image_generation::ExecutionGenerationBootInfoSealCustodyV1::bootinfo_seal_digest_exact(
            self.bootinfo.as_ref()?,
            identity,
        )
    }
}
impl image_generation::ExecutionGenerationParticipantResourceCustodyV1<1>
    for AarchImageReplacementResourcesV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        _commit: image_generation::ExecutionGenerationCohortCommitIdentityV1<1>,
    ) {
        if self.identity != identity || !self.hidden || self.visible {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.visible = true; // only owner-local phase publication in the common post-CAS hook
    }
}
impl Drop for AarchImageReplacementResourcesV1 {
    fn drop(&mut self) {
        if !self.terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// All image bytes/roots have committed and the old image has been reclaimed,
/// but this target remains frozen until the Linux payload has completed.
#[must_use = "commit the personality payload before releasing the successor to EL0"]
pub(crate) struct AarchCommittedImageReplacementV1 {
    values: AarchImageSwapValuesV1,
    domains: Option<ImageRuntimeTransfersV1>,
    _owner_local: core::marker::PhantomData<*mut ()>,
}
#[derive(Clone, Copy)]
pub(crate) struct AarchImageSwapValuesV1 {
    pub(crate) old_root: u64,
    pub(crate) new_root: u64,
    pub(crate) old_incarnation: u64,
    pub(crate) new_incarnation: u64,
}
impl AarchCommittedImageReplacementV1 {
    pub(crate) const fn receipt_values(&self) -> AarchImageSwapValuesV1 {
        self.values
    }
    pub(crate) fn release_target_infallible(mut self) {
        self.domains.take().unwrap().release_writers();
    }
}
impl Drop for AarchCommittedImageReplacementV1 {
    fn drop(&mut self) {
        if self.domains.is_some() {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

fn rollback_unbound_image_resources(
    staged: image_generation::UnpublishedProcessGenerationV1<AarchImageReplacementResourcesV1>,
) -> RolledBackImageResourcesV1 {
    let identity = staged.identity();
    let rollback = staged
        .prepare_rollback_before_cas(identity)
        .unwrap_or_else(|(_, owner)| {
            core::mem::forget(owner);
            proc_group_exit_preclaimed_fail_stop()
        });
    let mut restored = None;
    rollback.finish_fully_rolled_back(|resources, observed| {
        if observed != identity {
            proc_group_exit_preclaimed_fail_stop();
        }
        restored = Some(resources.unwrap().rollback());
        image_generation::GenerationRollbackReceiptV1::new(identity, 5, true)
    });
    restored.unwrap()
}

fn rollback_prepared_image_resources(
    cohort: image_generation::PreparedImageReplacementSelectorV1<
        AarchImageReplacementResourcesV1,
        image_generation::NoEndpointSetCohortCustodyV1<1>,
    >,
) {
    let commit = cohort.commit_identity();
    let mut restored = None;
    let (_, authority) = cohort
        .rollback_replacement_before_cas(commit, |[resources], auxiliary, [identity]| {
            drop(auxiliary);
            restored = Some(resources.rollback());
            [image_generation::GenerationRollbackReceiptV1::new(
                identity, 5, true,
            )]
        })
        .unwrap_or_else(|(_, cohort)| {
            core::mem::forget(cohort);
            proc_group_exit_preclaimed_fail_stop()
        });
    restored.unwrap().restore(authority);
}

fn defer_prepared_image_resources(
    cohort: image_generation::PreparedImageReplacementSelectorV1<
        AarchImageReplacementResourcesV1,
        image_generation::NoEndpointSetCohortCustodyV1<1>,
    >,
) -> AarchPreparedImageReplacementV1 {
    let commit = cohort.commit_identity();
    let mut restored = None;
    let (_, authority) = cohort
        .rollback_replacement_before_cas(commit, |[resources], auxiliary, [identity]| {
            drop(auxiliary);
            restored = Some(resources.rollback_to(ImageRollbackDispositionV1::RetainStaging));
            // The preparation's owners have all returned to old runtime or
            // original staging; this does not claim the new allocation freed.
            [image_generation::GenerationRollbackReceiptV1::new(
                identity, 5, true,
            )]
        })
        .unwrap_or_else(|(_, cohort)| {
            core::mem::forget(cohort);
            proc_group_exit_preclaimed_fail_stop()
        });
    restored.unwrap().restore_staging(authority)
}

impl AarchPreparedImageReplacementV1 {
    /// The caller's own swap (DESIGN-EXEC-1210): commit this finished own
    /// image, reserved by `reserve_own_swap` and polled quiescent, with no
    /// request wait. Deferred keeps the image (a lock was contended); Err is
    /// before the selector CAS and has destroyed the new image.
    pub(crate) fn commit_own_image(
        mut self,
        entry: u64,
        stack: u64,
        payload: &mut impl ImageReplacementPayloadV1,
        site: &Cell<RejectionSite>,
    ) -> Result<AarchImageCommitOutcomeV1, ProcError> {
        site.set(RejectionSite::ImagePrecondition);
        let preparation_rejection = &Cell::new(None);
        if self.memory.is_none()
            || self.builder.is_some()
            || !self
                .reservation
                .as_ref()
                .is_some_and(ImageSourceReservationV1::revalidate)
        {
            return Err(ProcError::Busy);
        }
        if matches!(self.reservation,Some(ImageSourceReservationV1::Shared(_))) {
            return self.commit_shared_member_image(entry, stack, payload, site, preparation_rejection);
        }
        site.set(RejectionSite::Resident);
        let Some(mut slots) = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.try_lock() else {
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        let owned = self.reservation.as_ref().and_then(ImageSourceReservationV1::owned).ok_or(ProcError::Busy)?;
        let old_identity = owned.identity;
        let nonce = owned.nonce;
        let Some(slot) = slots.iter().position(|slot| matches!(slot,
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(r) if r.identity == old_identity
                && r.image_replacement_nonce == Some(nonce) && r.publication_receipt.as_ref().is_some_and(|p| p.revalidate_exact())))
        else {
            drop(slots);
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        let AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) = &mut slots[slot]
        else {
            proc_group_exit_preclaimed_fail_stop();
        };
        let mut old = resident.publication_receipt.take().unwrap();
        let authority = old.retirement_authority.take().unwrap();
        let quiescence = self
            .waitset_quiescence
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let domains = ImageRuntimeTransfersV1::take_old(&mut old, quiescence);
        let mapping = ImageDomainTransferV1::Old(old.mapping_lease.take().unwrap());
        let identity = self.identity;
        let mut resources = AarchImageReplacementResourcesV1 {
            identity,
            stage: Some(self),
            old: Some(old),
            slots: Some(slots),
            slot,
            domains: Some(domains),
            mapping: Some(mapping),
            bootinfo: None,
            new_access: None,
            exclusive: None,
            memory: None,
            proc_table: None,
            previous_entry: ProcEntry::new(),
            next_entry: ProcEntry::new(),
            page_transfer: None,
            entry,
            stack,
            hidden: false,
            visible: false,
            terminal: false,
        };
        site.set(RejectionSite::BootInfo);
        resources.bootinfo = match resources
            .stage
            .as_mut()
            .unwrap()
            .tables
            .as_mut()
            .unwrap()
            .detach_bootinfo_seal_owner()
        {
            Ok(bootinfo) => Some(bootinfo),
            Err(_) => {
                resources.rollback().restore(authority);
                return Err(ProcError::Busy);
            }
        };
        site.set(RejectionSite::GenerationStage);
        let reservation = image_generation::UnpublishedProcessGenerationV1::reserve(identity);
        let staged = match reservation.stage_exact_resources::<1, _>(identity, resources) {
            Ok(staged) => staged,
            Err((_, reservation, resources)) => {
                let restored = resources.rollback();
                reservation
                    .prepare_rollback_before_cas(identity)
                    .unwrap_or_else(|(_, r)| {
                        core::mem::forget(r);
                        proc_group_exit_preclaimed_fail_stop()
                    })
                    .finish_fully_rolled_back(|resource, observed| {
                        if resource.is_some() || observed != identity {
                            proc_group_exit_preclaimed_fail_stop();
                        }
                        image_generation::GenerationRollbackReceiptV1::new(identity, 0, true)
                    });
                restored.restore(authority);
                return Err(ProcError::Busy);
            }
        };
        site.set(RejectionSite::Auxiliary);
        let Some(auxiliary) =
            image_generation::NoEndpointSetCohortCustodyV1::<1>::prepare_exact([identity])
        else {
            rollback_unbound_image_resources(staged).restore(authority);
            return Err(ProcError::Busy);
        };
        site.set(RejectionSite::Selector);
        let selector = match prepare_aarch_execution_generation_selector_v1(identity.full_pid()) {
            Ok(selector) => selector,
            Err(_) => {
                drop(auxiliary);
                rollback_unbound_image_resources(staged).restore(authority);
                return Err(ProcError::Busy);
            }
        };
        site.set(RejectionSite::ReplacementBind);
        let mut cohort = match image_generation::prepare_image_replacement_selector_exact(
            staged, identity, auxiliary, selector, authority,
        ) {
            Ok(cohort) => cohort,
            Err((_, staged, auxiliary, selector, authority)) => {
                drop(auxiliary);
                drop(selector);
                rollback_unbound_image_resources(staged).restore(authority);
                return Err(ProcError::Busy);
            }
        };
        site.set(RejectionSite::Architecture);
        let prepared = cohort.prepare_architecture_with(|[resources], _, proof| {
            resources.prepare_architecture(proof, site, preparation_rejection)?;
            site.set(RejectionSite::LinuxPreflight);
            payload
                .preflight_before_selector(
                    resources
                        .domains
                        .as_ref()
                        .ok_or(ProcError::Busy)?
                        .config
                        .prepared(),
                )
                .map_err(ImageArchitecturePreparationErrorV1::Rejected)
        });
        if let Err(error) = prepared.unwrap_or(Err(ImageArchitecturePreparationErrorV1::Rejected(
            ProcError::Busy,
        ))) {
            match error {
                ImageArchitecturePreparationErrorV1::ContextContended
                | ImageArchitecturePreparationErrorV1::ProcTableContended
                | ImageArchitecturePreparationErrorV1::CapTableContended
                | ImageArchitecturePreparationErrorV1::CreationIntroductionsActive
                | ImageArchitecturePreparationErrorV1::SchedulerOperationActive
                | ImageArchitecturePreparationErrorV1::MappingContended => {
                    return Ok(AarchImageCommitOutcomeV1::Deferred(
                        defer_prepared_image_resources(cohort),
                    ));
                }
                ImageArchitecturePreparationErrorV1::Rejected(error) => {
                    rollback_prepared_image_resources(cohort);
                    return Err(error);
                }
            }
        }
        site.set(RejectionSite::SelectorCommit);
        let commit = cohort.commit_identity();
        let result =
            match cohort.replace_selector_with_materializer(commit, |[resources], _, observed| {
                if observed != commit {
                    proc_group_exit_preclaimed_fail_stop();
                }
                resources.materialize();
                payload.materialize_hidden_infallible();
            }) {
                Ok(result) => result,
                Err((_, cohort)) => {
                    rollback_prepared_image_resources(cohort);
                    return Err(ProcError::Busy);
                }
            };
        let published = result.cohort;
        let receipt = published
            .owner_local_commit_receipt_projection_exact()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let ([resources], auxiliary, new_authority) = published
            .handoff_all_to_runtime_exact(commit)
            .unwrap_or_else(|(_, p)| {
                core::mem::forget(p);
                proc_group_exit_preclaimed_fail_stop()
            });
        drop(auxiliary);
        Ok(AarchImageCommitOutcomeV1::Committed(resources.finish(
            receipt,
            new_authority,
            result.retired,
        )))
    }
}

include!("aarch64_shared_image_commit.rs");
