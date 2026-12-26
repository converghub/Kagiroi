// First private image for a running member of a surviving address space.
// There is no predecessor selector for the child. Only its own runtime
// domains and its single membership move through the initial selector.
pub(crate) struct AarchSharedImageResourcesV1 {
    identity: UnpublishedGenerationIdentityV1,
    stage: Option<AarchPreparedImageReplacementV1>,
    bootinfo: Option<paging::UnpublishedBootInfoSealOwnerV1>,
    slot: Option<AarchInitialGenerationRuntimeCustodyReservationV1>,
    domains: Option<ImageRuntimeTransfersV1>,
    mapping: Option<crate::memory::mapping_lease::SharedMemberMappingPublicationV1>,
    memory: Option<crate::memory::proc_mem::SharedMemberPrivateMemoryV1>,
    new_access: Option<crate::sched::PreparedExecutionUserAccessRootRegistrationV1>,
    previous_access: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
    proc_table: Option<MutexGuard<'static, ProcTable>>,
    old_entry: ProcEntry,
    new_entry: ProcEntry,
    transfer: Option<paging::PreparedUnpublishedUserPageTablesTransferV1>,
    hidden: bool,
    visible: bool,
}

impl AarchSharedImageResourcesV1 {
    fn prepare_domains(
        &mut self,
        entry: u64,
        stack: u64,
        site: &Cell<RejectionSite>,
        rejection: &Cell<Option<abi::image_replacement_observer::PreparationRejectionDetailV4>>,
        payload: &impl ImageReplacementPayloadV1,
    ) -> Result<(), ImageArchitecturePreparationErrorV1> {
        let stage = self.stage.as_mut().ok_or(ProcError::Busy)?;
        let Some(ImageSourceReservationV1::Shared(shared)) = stage.reservation.as_mut() else {
            return Err(ProcError::Busy.into());
        };
        let core::task::Poll::Ready(member) =
            image_generation::SharedMemberImageBindingV1::from_reservation(shared, self.identity)
        else {
            return Err(ImageArchitecturePreparationErrorV1::MappingContended);
        };
        let member = member.ok_or(ProcError::Busy)?;
        let old = member.previous();
        let observed = shared.observed;
        let crate::sched::execution_clone_origin::ImageExecutionSourceV1::Shared {
            owner_pid, ..
        } = shared.source
        else {
            return Err(ProcError::Busy.into());
        };
        site.set(RejectionSite::ExecutionAccess);
        self.previous_access = Some(
            crate::sched::prepare_execution_user_access_exclusive(
                old.full_pid(),
                old.root(),
                observed.incarnation,
                observed.address_revision,
            )
            .map_err(|_| ImageArchitecturePreparationErrorV1::MappingContended)?,
        );
        let quiescence = stage.waitset_quiescence.take().ok_or(ProcError::Busy)?;
        self.domains = Some(ImageRuntimeTransfersV1::shared(&member, quiescence));
        let domains = self.domains.as_mut().unwrap();
        domains.prepare(
            &image_generation::ImageRuntimeBindingV1::Shared(&member),
            entry,
            stack,
            site,
            rejection,
        )?;
        site.set(RejectionSite::RequestWait);
        if !domains.waitset.prepared().validates_own_swap() {
            return Err(ProcError::Busy.into());
        }
        site.set(RejectionSite::Mapping);
        let prepared = shared.new_mapping.take().ok_or(ProcError::Busy)?;
        match crate::memory::mapping_lease::SharedMemberMappingPublicationV1::prepare(
            &shared.membership,
            prepared,
            old.root(),
            observed.incarnation,
            self.identity,
        ) {
            Ok(mapping) => self.mapping = Some(mapping),
            Err(prepared) => {
                shared.new_mapping = Some(prepared);
                return Err(ImageArchitecturePreparationErrorV1::MappingContended);
            }
        }
        site.set(RejectionSite::NewExecutionAccess);
        self.new_access = Some(
            crate::sched::prepare_unpublished_execution_user_access_root_registration_exact(
                self.identity,
                self.mapping.as_ref().unwrap().incarnation(),
            )
            .map_err(|_| ProcError::Busy)?,
        );
        site.set(RejectionSite::OldMemory);
        let memory = stage.memory.take().ok_or(ProcError::Busy)?;
        match crate::memory::proc_mem::SharedMemberPrivateMemoryV1::prepare(memory, owner_pid) {
            Ok(memory) => self.memory = Some(memory),
            Err(memory) => {
                stage.memory = Some(memory);
                return Err(ImageArchitecturePreparationErrorV1::MappingContended);
            }
        }
        site.set(RejectionSite::ProcEntry);
        let table = PROC_TABLE
            .try_lock()
            .ok_or(ImageArchitecturePreparationErrorV1::ProcTableContended)?;
        let previous = table.get_opt(old.full_pid()).ok_or(ProcError::Busy)?;
        let slot = &table.slots[pid_index(old.full_pid())];
        if previous.cr3_phys != old.root()
            || previous.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED
            || slot.cohort_identity.is_some()
        {
            return Err(ProcError::Busy.into());
        }
        let t = stage.tables.as_ref().ok_or(ProcError::Busy)?.tables();
        self.old_entry = previous;
        self.new_entry = ProcEntry {
            cr3_phys: t.l0_phys,
            entry,
            stack,
            l2_low_phys: t.l2_low_phys,
            l2_userhi_phys: t.l2_userhi_phys,
            l2_userhi13_phys: t.l2_userhi13_phys,
            l2_private_phys: t.l2_private_phys,
            ..previous
        };
        if self.new_entry.creation_root == old.root() {
            self.new_entry.creation_root = t.l0_phys;
        }
        self.proc_table = Some(table);
        payload
            .preflight_before_selector(domains.config.prepared())
            .map_err(ImageArchitecturePreparationErrorV1::Rejected)
    }

    fn materialize(&mut self) {
        let stage = self.stage.as_mut().unwrap();
        let Some(ImageSourceReservationV1::Shared(shared)) = stage.reservation.as_ref() else {
            proc_group_exit_preclaimed_fail_stop()
        };
        let domains = self.domains.as_mut().unwrap();
        let mut tables = stage.tables.take().unwrap();
        if self.hidden
            || tables
                .reattach_bootinfo_seal_owner(self.bootinfo.take().unwrap())
                .is_err()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.transfer = Some(
            tables
                .prepare_proc_transfer(domains.address.prepared().planned_identity())
                .unwrap_or_else(|t| {
                    core::mem::forget(t);
                    proc_group_exit_preclaimed_fail_stop()
                }),
        );
        self.mapping
            .as_mut()
            .unwrap()
            .materialize(&shared.membership);
        domains.materialize();
        self.memory.as_mut().unwrap().materialize();
        let slot =
            &mut self.proc_table.as_mut().unwrap().slots[pid_index(self.identity.full_pid())];
        if slot.entry != self.old_entry || slot.cohort_identity.is_some() {
            proc_group_exit_preclaimed_fail_stop();
        }
        slot.entry = self.new_entry;
        slot.cohort_identity = Some(self.identity);
        self.hidden = true;
    }

    fn cancel(mut self) -> AarchPreparedImageReplacementV1 {
        if self.visible {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut stage = self.stage.take().unwrap();
        let Some(ImageSourceReservationV1::Shared(shared)) = stage.reservation.as_mut() else {
            proc_group_exit_preclaimed_fail_stop()
        };
        if self.hidden {
            let slot =
                &mut self.proc_table.as_mut().unwrap().slots[pid_index(self.identity.full_pid())];
            if slot.entry != self.new_entry || slot.cohort_identity != Some(self.identity) {
                proc_group_exit_preclaimed_fail_stop();
            }
            slot.entry = self.old_entry;
            slot.cohort_identity = None;
        }
        drop(self.proc_table.take());
        if let Some(memory) = self.memory.take() {
            stage.memory = Some(memory.rollback());
        }
        drop(self.new_access.take());
        if let Some(mapping) = self.mapping.take() {
            shared.new_mapping = mapping.rollback(&shared.membership);
        }
        if let Some(domains) = self.domains.take() {
            domains.cancel_shared();
        }
        drop(self.previous_access.take());
        if let Some(transfer) = self.transfer.take() {
            stage.tables = Some(transfer.rollback_before_publication_infallible());
        }
        if let Some(boot) = self.bootinfo.take()
            && stage
                .tables
                .as_mut()
                .unwrap()
                .reattach_bootinfo_seal_owner(boot)
                .is_err()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(self.slot.take());
        stage
    }

    fn finish(
        mut self,
        receipt: image_generation::GenericCohortCommitReceiptV1<1>,
        authority: image_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) -> AarchCommittedImageReplacementV1 {
        if !self.hidden || !self.visible || receipt.admissions()[0].identity() != self.identity {
            proc_group_exit_preclaimed_fail_stop();
        }
        let stage = self.stage.as_ref().unwrap();
        let Some(ImageSourceReservationV1::Shared(shared)) = stage.reservation.as_ref() else {
            proc_group_exit_preclaimed_fail_stop()
        };
        let origin = shared.observed;
        let domains = self.domains.as_mut().unwrap();
        let planned = domains.address.prepared().planned_identity();
        let (runtime, address, creation) = domains.commit_owners();
        let new_incarnation = self.mapping.as_ref().unwrap().incarnation();
        let mapping = self.mapping.take().unwrap().finish();
        let access = self
            .new_access
            .take()
            .unwrap()
            .finish_runtime_handoff_infallible();
        self.memory
            .take()
            .unwrap()
            .finish(self.transfer.as_ref().unwrap().owner_ref());
        let publication = AarchPublishedInitialGenerationRuntimeCustodyV1 {
            identity: self.identity,
            commit_receipt: receipt,
            mapping_lease: Some(mapping),
            execution_user_access: Some(access),
            retirement_authority: Some(authority),
            retirement_permits: None,
            runtime: Some(runtime),
            address_identity: Some(address),
            creation_admission: Some(creation),
            root_member_retirement: None,
        };
        let mut reserved = self.slot.take().unwrap();
        let slots = reserved.slots.as_mut().unwrap();
        if !matches!(slots.get(reserved.slot_index),Some(AarchInitialGenerationRuntimeCustodySlotV1::Reserved{identity}) if *identity==self.identity)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        slots[reserved.slot_index] = AarchInitialGenerationRuntimeCustodySlotV1::Resident(
            AarchInitialGenerationRuntimeResidentV1 {
                identity: self.identity,
                hidden_custody: None,
                hidden_pair_custody: None,
                publication_receipt: Some(publication),
                pair_member: None,
                pair_publication: None,
                image_replacement_nonce: None,
            },
        );
        reserved.armed = false;
        self.transfer
            .take()
            .unwrap()
            .commit_after_proc_identity_publication_infallible(planned);
        drop(self.proc_table.take());
        drop(self.previous_access.take());
        drop(reserved);
        let values = AarchImageSwapValuesV1 {
            old_root: origin.root,
            new_root: self.identity.root(),
            old_incarnation: origin.incarnation,
            new_incarnation,
        };
        drop(self.stage.take());
        AarchCommittedImageReplacementV1 {
            values,
            domains: self.domains.take(),
            _owner_local: core::marker::PhantomData,
        }
    }
}

impl image_generation::ExecutionGenerationBootInfoSealCustodyV1 for AarchSharedImageResourcesV1 {
    fn bootinfo_seal_digest_exact(&self, id: UnpublishedGenerationIdentityV1) -> Option<[u8; 32]> {
        if self.identity != id || self.hidden || self.visible {
            return None;
        }
        image_generation::ExecutionGenerationBootInfoSealCustodyV1::bootinfo_seal_digest_exact(
            self.bootinfo.as_ref()?,
            id,
        )
    }
}
impl image_generation::ExecutionGenerationParticipantResourceCustodyV1<1>
    for AarchSharedImageResourcesV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        id: UnpublishedGenerationIdentityV1,
        _: image_generation::ExecutionGenerationCohortCommitIdentityV1<1>,
    ) {
        if self.identity != id || !self.hidden || self.visible {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.visible = true;
    }
}

type SharedImageCohortV1 = image_generation::PreparedExecutionGenerationCohortV1<
    AarchSharedImageResourcesV1,
    image_generation::NoEndpointSetCohortCustodyV1<1>,
    1,
>;

fn cancel_first_image(cohort: SharedImageCohortV1) -> AarchPreparedImageReplacementV1 {
    let commit = cohort.commit_identity();
    let mut stage = None;
    cohort
        .rollback_all_before_cas(commit, |[resources], aux, [id]| {
            drop(aux);
            if resources.identity != id {
                proc_group_exit_preclaimed_fail_stop();
            }
            stage = Some(resources.cancel());
            [image_generation::GenerationRollbackReceiptV1::new(
                id, 5, true,
            )]
        })
        .unwrap_or_else(|(_, c)| {
            core::mem::forget(c);
            proc_group_exit_preclaimed_fail_stop()
        });
    stage.unwrap()
}

impl AarchPreparedImageReplacementV1 {
    fn commit_shared_member_image(
        mut self,
        entry: u64,
        stack: u64,
        payload: &mut impl ImageReplacementPayloadV1,
        site: &Cell<RejectionSite>,
        rejection: &Cell<Option<abi::image_replacement_observer::PreparationRejectionDetailV4>>,
    ) -> Result<AarchImageCommitOutcomeV1, ProcError> {
        let id = self.identity;
        site.set(RejectionSite::Resident);
        let Some(slot) = AarchInitialGenerationRuntimeCustodyReservationV1::prepare_exact(id)
        else {
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        site.set(RejectionSite::Auxiliary);
        let Some(aux) = image_generation::NoEndpointSetCohortCustodyV1::<1>::prepare_exact([id])
        else {
            drop(slot);
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        site.set(RejectionSite::Selector);
        let Ok(selector) = prepare_aarch_execution_generation_selector_v1(id.full_pid()) else {
            drop(aux);
            drop(slot);
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        site.set(RejectionSite::BootInfo);
        let Some(Ok(boot)) = self
            .tables
            .as_mut()
            .map(|tables| tables.detach_bootinfo_seal_owner())
        else {
            drop(selector);
            drop(aux);
            drop(slot);
            return Ok(AarchImageCommitOutcomeV1::Deferred(self));
        };
        let resources = AarchSharedImageResourcesV1 {
            identity: id,
            stage: Some(self),
            bootinfo: Some(boot),
            slot: Some(slot),
            domains: None,
            mapping: None,
            memory: None,
            new_access: None,
            previous_access: None,
            proc_table: None,
            old_entry: ProcEntry::new(),
            new_entry: ProcEntry::new(),
            transfer: None,
            hidden: false,
            visible: false,
        };
        site.set(RejectionSite::GenerationStage);
        let owner = image_generation::UnpublishedProcessGenerationV1::reserve(id);
        let staged = match owner.stage_exact_resources::<1, _>(id, resources) {
            Ok(staged) => staged,
            Err((_, owner, resources)) => {
                drop(resources.cancel());
                let rollback = owner
                    .prepare_rollback_before_cas(id)
                    .unwrap_or_else(|(_, o)| {
                        core::mem::forget(o);
                        proc_group_exit_preclaimed_fail_stop()
                    });
                rollback.finish_fully_rolled_back(|res, observed| {
                    if res.is_some() || observed != id {
                        proc_group_exit_preclaimed_fail_stop();
                    }
                    image_generation::GenerationRollbackReceiptV1::new(id, 0, true)
                });
                return Err(ProcError::Busy);
            }
        };
        let mut cohort = match image_generation::prepare_generation_cohort_commit_exact(
            [staged],
            [id],
            aux,
            selector,
        ) {
            Ok(c) => c,
            Err((_, [staged], aux, selector)) => {
                drop(aux);
                drop(selector);
                staged
                    .prepare_rollback_before_cas(id)
                    .unwrap_or_else(|(_, o)| {
                        core::mem::forget(o);
                        proc_group_exit_preclaimed_fail_stop()
                    })
                    .finish_fully_rolled_back(|res, observed| {
                        let resources = res.unwrap();
                        if observed != id {
                            proc_group_exit_preclaimed_fail_stop();
                        }
                        drop(resources.cancel());
                        image_generation::GenerationRollbackReceiptV1::new(id, 5, true)
                    });
                return Err(ProcError::Busy);
            }
        };
        let prepared = cohort
            .with_shared_member_resources(|r| {
                r.prepare_domains(entry, stack, site, rejection, payload)
            })
            .unwrap_or(Err(ImageArchitecturePreparationErrorV1::Rejected(
                ProcError::Busy,
            )));
        if let Err(error) = prepared {
            let stage = cancel_first_image(cohort);
            return match error {
                ImageArchitecturePreparationErrorV1::Rejected(error) => Err(error),
                _ => Ok(AarchImageCommitOutcomeV1::Deferred(stage)),
            };
        }
        site.set(RejectionSite::SelectorCommit);
        let commit = cohort.commit_identity();
        let result = match cohort.commit_with_materializer(commit, |[r], _, observed| {
            if observed != commit {
                proc_group_exit_preclaimed_fail_stop();
            }
            r.materialize();
            payload.materialize_hidden_infallible();
        }) {
            Ok(result) => result,
            Err((_, cohort)) => {
                drop(cancel_first_image(cohort));
                return Err(ProcError::Busy);
            }
        };
        let published = result;
        let receipt = published
            .owner_local_commit_receipt_projection_exact()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let ([resources], aux, authority) = published
            .handoff_all_to_runtime_exact(commit)
            .unwrap_or_else(|(_, p)| {
                core::mem::forget(p);
                proc_group_exit_preclaimed_fail_stop()
            });
        drop(aux);
        Ok(AarchImageCommitOutcomeV1::Committed(
            resources.finish(receipt, authority),
        ))
    }
}
