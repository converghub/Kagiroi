use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(any(test, kagiroi_linux_personality_active))]
#[path = "aarch64_image_replacement.rs"]
mod image_replacement;
mod initial_spawn_endpoint;
#[cfg(kagiroi_linux_personality_active)]
pub(crate) use image_replacement::{
    AarchImageCommitOutcomeV1, AarchImageStagingBatchV1, AarchPreparedImageReplacementV1,
    ImageReplacementPayloadV1, OwnSwapRefusalV1, OwnSwapSourceV1,
};
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) use image_replacement::{
    AarchImageReplacementResourcesV1, AarchSharedImageResourcesV1, SharedImageReservationV1,
};
#[path = "../resident_owner_read.rs"]
mod resident_owner_read;
pub(crate) use initial_spawn_endpoint::begin_current_initial_spawn_endpoint_bind_exact;
type AarchInitialSpawnEndpointMemberV1 =
    crate::proc::initial_spawn_endpoint::InitialSpawnEndpointMemberV1<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >;
use crate::sync::{Mutex, MutexGuard};

// Reserved PID slots (index 0..RESERVED_PID_BOUND-1) are fixed to kernel/libOS
// service processes: 0=kernel, 1=OrchestratorOS, 2=DisplayOS, 3=StorageOS, 4=NetworkOS, 5=DiagnosticsOS.
pub const RESERVED_PID_BOUND: usize = abi::proc::PID_RESERVED_SERVICE_BOUND_V1;
pub const PID_INDEX_BITS: u32 = abi::proc::PID_INDEX_BITS_V1;
const PID_GENERATION_BITS: u32 = abi::proc::PID_GENERATION_BITS_V1;
const PID_INDEX_MASK: u32 = abi::proc::PID_SLOT_MASK_V1;
pub const MAX_ENVS: usize = abi::proc::PID_SLOT_COUNT_V1;

use crate::proc::pid_generation_core::PublicTaskTag;
static PUBLIC_TASK_TAGS: [PublicTaskTag; MAX_ENVS] = [const { PublicTaskTag::new() }; MAX_ENVS];

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn publish_public_task_tag(pid: u32, tag: u32) {
    PUBLIC_TASK_TAGS[abi::proc::pid_slot_v1(pid)].publish(pid, tag);
}

pub(crate) fn public_task_identity_word(pid: u32) -> u64 {
    PUBLIC_TASK_TAGS[abi::proc::pid_slot_v1(pid)].word_for(pid)
}

pub use crate::proc::aarch_registration_core::ProcEntry;
use crate::proc::aarch_registration_core::{
    self as registration_core, ProcSlot, proc_slot_visible_pid_exact,
};

pub struct ProcTable {
    snapshot_slots: registration_core::ProcSnapshotSlots,
    slots: [ProcSlot; MAX_ENVS],
    next_hint: usize,
}

impl ProcTable {
    pub const fn new() -> Self {
        const SLOT: ProcSlot = ProcSlot::vacant();
        Self {
            snapshot_slots: registration_core::ProcSnapshotSlots::new(),
            slots: [SLOT; MAX_ENVS],
            next_hint: RESERVED_PID_BOUND,
        }
    }

    fn ensure_pid_mutable(&self, pid: u32) -> Result<(), ProcError> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(ProcError::InvalidPid);
        }
        let slot = self.slot(pid).ok_or(ProcError::InvalidPid)?;
        if slot.retirement_reserved {
            Err(ProcError::Busy)
        } else {
            Ok(())
        }
    }

    pub fn capacity(&self) -> usize {
        MAX_ENVS
    }

    fn slot(&self, pid: u32) -> Option<&ProcSlot> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return None;
        }
        let (idx, generation) = decode_pid(pid);
        let slot = self.slots.get(idx)?;
        if proc_slot_visible_pid_exact(idx, slot) != Some(pid) {
            return None;
        }
        if idx >= RESERVED_PID_BOUND && (generation == 0 || slot.generation != generation) {
            return None;
        }
        Some(slot)
    }

    fn slot_mut(&mut self, pid: u32) -> Option<&mut ProcSlot> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return None;
        }
        let (idx, generation) = decode_pid(pid);
        if self
            .slots
            .get(idx)
            .is_none_or(|slot| proc_slot_visible_pid_exact(idx, slot) != Some(pid))
        {
            return None;
        }
        let slot = self.slots.get_mut(idx)?;
        if idx >= RESERVED_PID_BOUND && (generation == 0 || slot.generation != generation) {
            return None;
        }
        Some(slot)
    }

    pub fn for_each_active<F>(&self, mut f: F)
    where
        F: FnMut(u32, &ProcEntry, u16, usize),
    {
        for (idx, slot) in self.slots.iter().enumerate().skip(RESERVED_PID_BOUND) {
            let Some(pid) = proc_slot_visible_pid_exact(idx, slot) else {
                continue;
            };
            f(pid, &slot.entry, slot.generation, idx);
        }
    }

    pub fn for_each_active_including_reserved<F>(&self, f: F)
    where
        F: FnMut(u32, &ProcEntry, u16, usize),
    {
        self.snapshot_slots.for_each_visible(&self.slots, f);
    }

    pub fn first_active_pid(&self) -> Option<u32> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(pid) = proc_slot_visible_pid_exact(idx, slot) {
                return Some(pid);
            }
        }
        None
    }

    #[cfg(test)]
    fn alloc_pid(&mut self) -> Result<u32, ProcError> {
        let cap = self.capacity();
        if cap <= RESERVED_PID_BOUND {
            return Err(ProcError::TableFull);
        }
        let mut idx = self.next_hint.max(RESERVED_PID_BOUND);
        for _ in 0..cap {
            if idx >= cap {
                idx = RESERVED_PID_BOUND;
            }
            let slot = &mut self.slots[idx];
            if slot.available_for_registration() {
                let Some(next_generation) =
                    crate::proc::pid_generation_core::next_pid_generation(slot.generation)
                else {
                    idx = idx.saturating_add(1);
                    continue;
                };
                self.snapshot_slots.reserve(idx);
                slot.used = true;
                slot.generation = next_generation;
                slot.entry = ProcEntry::new();
                slot.cohort_identity = None;
                self.next_hint = idx + 1;
                return Ok(encode_pid(idx, slot.generation));
            }
            idx = idx.saturating_add(1);
        }
        Err(ProcError::TableFull)
    }

    #[cfg(test)]
    fn register_reserved(&mut self, pid: u32, entry: ProcEntry) -> Result<(), ProcError> {
        let (idx, generation) = decode_pid(pid);
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || idx >= RESERVED_PID_BOUND
            || generation != 0
            || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
        {
            return Err(ProcError::InvalidPid);
        }
        let slot = &mut self.slots[idx];
        if !slot.available_for_registration() {
            return Err(ProcError::Busy);
        }
        slot.entry = entry;
        slot.cohort_identity = None;
        slot.used = true;
        slot.generation = 0;
        self.snapshot_slots.reserve(idx);
        Ok(())
    }

    #[cfg(test)]
    fn register_pid(&mut self, pid: u32, entry: ProcEntry) -> Result<(), ProcError> {
        let (idx, generation) = decode_pid(pid);
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || idx >= self.slots.len()
            || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
        {
            return Err(ProcError::InvalidPid);
        }
        let slot = &mut self.slots[idx];
        if !slot.available_for_registration() {
            return Err(ProcError::Busy);
        }
        if idx < RESERVED_PID_BOUND && generation != 0 {
            return Err(ProcError::InvalidPid);
        }
        if idx >= RESERVED_PID_BOUND && generation == 0 {
            return Err(ProcError::InvalidPid);
        }
        if idx >= RESERVED_PID_BOUND
            && !crate::proc::pid_generation_core::direct_registration_generation_allowed(
                slot.generation,
                generation,
            )
        {
            return Err(ProcError::Busy);
        }
        slot.entry = entry;
        slot.cohort_identity = None;
        slot.used = true;
        slot.generation = generation;
        self.snapshot_slots.reserve(idx);
        Ok(())
    }

    fn reserve_registration_slot(&mut self, pid: u32, entry: ProcEntry) -> Result<(), ProcError> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || pid_index(pid) >= self.slots.len()
            || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
        {
            return Err(ProcError::InvalidPid);
        }
        registration_core::reserve_registration_slot(
            &mut self.slots,
            pid,
            entry,
            crate::sched::execution_retirement::slot_available_for_registration,
        )
        .map_err(ProcError::from)?;
        self.snapshot_slots.reserve(pid_index(pid));
        Ok(())
    }

    fn reserve_alloc_registration_slot(&mut self) -> Result<u32, ProcError> {
        let pid = registration_core::reserve_alloc_registration_slot(
            &mut self.slots,
            &mut self.next_hint,
            crate::sched::execution_retirement::slot_available_for_registration,
        )
        .map_err(ProcError::from)?;
        self.snapshot_slots.reserve(pid_index(pid));
        Ok(pid)
    }

    fn publish_reserved_registration(&mut self, pid: u32, entry: ProcEntry) -> bool {
        registration_core::publish_reserved_registration(&mut self.slots, pid, entry)
    }

    fn abort_reserved_registration(&mut self, pid: u32) -> bool {
        let aborted = registration_core::abort_reserved_registration(
            &mut self.slots,
            &mut self.next_hint,
            pid,
        );
        if aborted {
            self.snapshot_slots.vacate(pid_index(pid));
        }
        aborted
    }

    fn release_inner(
        &mut self,
        pid: u32,
        allow_reserved: bool,
        mut runtime_retirement: Option<&mut PidRuntimeGenerationRetirementV1>,
    ) -> Result<(), ProcError> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(ProcError::InvalidPid);
        }
        #[cfg(not(test))]
        if runtime_retirement
            .as_deref()
            .is_none_or(|retirement| !retirement.permits_proc_release(pid))
        {
            return Err(ProcError::Busy);
        }
        #[cfg(test)]
        if runtime_retirement.is_none() {
            self.ensure_pid_mutable(pid)?;
        }
        let (idx, generation) = decode_pid(pid);
        if idx >= self.slots.len() {
            return Err(ProcError::InvalidPid);
        }
        if idx < RESERVED_PID_BOUND && !allow_reserved {
            return Err(ProcError::ReservedPid);
        }
        let slot_is_releasable = self.slots.get(idx).is_some_and(|slot| {
            proc_slot_visible_pid_exact(idx, slot) == Some(pid)
                || runtime_retirement.as_deref().is_some_and(|retirement| {
                    retirement
                        .initial_generation
                        .as_ref()
                        .is_some_and(|generation| {
                            generation.retains_selector_closed_identity_exact()
                                && slot.used
                                && slot.cohort_identity == Some(generation.identity())
                                && slot.entry.cr3_phys == generation.identity().root()
                        })
                })
        });
        if !slot_is_releasable {
            return Err(ProcError::InvalidPid);
        }
        let slot = &mut self.slots[idx];
        if !slot.used || !abi::proc::env_creation_phase_is_valid_v1(slot.entry.creation_phase) {
            return Err(ProcError::InvalidPid);
        }
        if idx >= RESERVED_PID_BOUND && slot.generation != generation {
            return Err(ProcError::InvalidPid);
        }
        if runtime_retirement.is_some() && !slot.retirement_reserved {
            return Err(ProcError::Busy);
        }
        if let Some(retirement) = runtime_retirement.as_deref_mut() {
            retirement.retire_preempt_event_consumer_claims();
            retirement.clear_creation_admission_before_proc_release();
        } else {
            crate::sched::release_preempt_event_consumer_by_pid(pid);
        }
        slot.entry = ProcEntry::new();
        slot.cohort_identity = None;
        slot.registration_reserved = false;
        slot.retirement_reserved = false;
        slot.used = false;
        self.snapshot_slots.vacate(idx);
        #[cfg(test)]
        let _ = crate::sched::hint::clear_pid(pid);
        if idx < self.next_hint {
            self.next_hint = idx.max(RESERVED_PID_BOUND);
        }
        Ok(())
    }

    #[cfg(test)]
    fn release(&mut self, pid: u32) -> Result<(), ProcError> {
        self.release_inner(pid, false, None)
    }

    fn release_light_allow_reserved(
        &mut self,
        pid: u32,
        allow_reserved: bool,
        runtime_retirement: &mut PidRuntimeGenerationRetirementV1,
    ) -> Result<(), ProcError> {
        self.release_inner(pid, allow_reserved, Some(runtime_retirement))
    }

    #[cfg(test)]
    fn release_reserved_bootstrap_failed(&mut self, pid: u32) -> Result<(), ProcError> {
        self.release_inner(pid, true, None)
    }

    #[cfg(test)]
    fn set_user_tables(
        &mut self,
        pid: u32,
        l2_low_phys: u64,
        l2_userhi_phys: u64,
        l2_userhi13_phys: u64,
        l2_private_phys: abi::aarch64_private_memory::PrivateL2,
    ) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        slot.entry.l2_low_phys = l2_low_phys;
        slot.entry.l2_userhi_phys = l2_userhi_phys;
        slot.entry.l2_userhi13_phys = l2_userhi13_phys;
        slot.entry.l2_private_phys = l2_private_phys;
        Ok(())
    }

    pub fn set_entry_stack(&mut self, pid: u32, entry: u64, stack: u64) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        slot.entry.entry = entry;
        slot.entry.stack = stack;
        Ok(())
    }

    pub fn creation_transaction_matches(
        &self,
        pid: u32,
        creator_pid: u32,
        abort_res_id: u32,
        abort_generation: u16,
        root: u64,
    ) -> bool {
        self.slot(pid).is_some_and(|slot| {
            !slot.retirement_reserved
                && slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
                && slot.entry.creation_creator_pid == creator_pid
                && slot.entry.creation_abort_res_id == abort_res_id
                && slot.entry.creation_abort_generation == abort_generation
                && slot.entry.creation_root == root
                && slot.entry.cr3_phys == root
        })
    }

    pub fn reserve_creation_abort(
        &mut self,
        pid: u32,
        creator_pid: u32,
        abort_res_id: u32,
        abort_generation: u16,
        root: u64,
    ) -> Result<(), ProcError> {
        if !self.creation_transaction_matches(
            pid,
            creator_pid,
            abort_res_id,
            abort_generation,
            root,
        ) {
            return Err(ProcError::Busy);
        }
        self.slot_mut(pid)
            .ok_or(ProcError::InvalidPid)?
            .entry
            .creation_phase = abi::proc::ENV_CREATION_PHASE_ABORTING;
        Ok(())
    }

    pub fn reserve_creation_commit(
        &mut self,
        pid: u32,
        creator_pid: u32,
        abort_res_id: u32,
        abort_generation: u16,
        root: u64,
    ) -> Result<(), ProcError> {
        if !self.creation_transaction_matches(
            pid,
            creator_pid,
            abort_res_id,
            abort_generation,
            root,
        ) {
            return Err(ProcError::Busy);
        }
        self.slot_mut(pid)
            .ok_or(ProcError::InvalidPid)?
            .entry
            .creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTING;
        Ok(())
    }

    fn reserve_bootstrap_initial_image_commit(
        &mut self,
        pid: u32,
        root: u64,
    ) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        if root == 0
            || slot.entry.cr3_phys != root
            || slot.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || slot.entry.creation_creator_pid != 0
            || slot.entry.creation_abort_res_id != 0
            || slot.entry.creation_abort_generation != 0
            || slot.entry.creation_root != 0
        {
            return Err(ProcError::Busy);
        }
        slot.entry.creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTING;
        Ok(())
    }

    /// Finalize only the ProcTable half of one initial-image commit.
    ///
    /// The production initial-image adapter retains a non-Copy
    /// `InitialImageProcCommitSuffixV1` while the execution-creation admission
    /// mirror deliberately remains `COMMITTING`.  Unlike the generic helper
    /// above, a precondition mismatch does not mutate either half: there is no
    /// suffix owner yet that could safely converge a partial outcome.
    fn finalize_initial_image_proc_commit(&mut self, pid: u32) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        if slot.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTING {
            return Err(ProcError::Busy);
        }
        slot.entry.creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        slot.entry.creation_abort_res_id = 0;
        slot.entry.creation_abort_generation = 0;
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn publish_fresh_address_space_runnable(
        &mut self,
        pid: u32,
        expected: ProcEntry,
    ) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        if expected.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || expected.creation_creator_pid != 0
            || expected.creation_abort_res_id != 0
            || expected.creation_abort_generation != 0
            || expected.creation_root != 0
            || slot.entry != expected
        {
            return Err(ProcError::Busy);
        }
        slot.entry.creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        Ok(())
    }

    pub fn poison_creation(&mut self, pid: u32) -> Result<(), ProcError> {
        self.ensure_pid_mutable(pid)?;
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        if slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED {
            return Err(ProcError::Busy);
        }
        slot.entry.creation_phase = abi::proc::ENV_CREATION_PHASE_POISONED;
        Ok(())
    }

    fn poison_committed_creation_after_publication_failure(
        &mut self,
        pid: u32,
    ) -> Result<(), ProcError> {
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        if slot.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED {
            return Err(ProcError::Busy);
        }
        slot.entry.creation_phase = abi::proc::ENV_CREATION_PHASE_POISONED;
        Ok(())
    }

    pub fn get_opt(&self, pid: u32) -> Option<ProcEntry> {
        self.slot(pid).map(|slot| slot.entry)
    }

    fn cohort_retirement_entry_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<ProcEntry> {
        let pid = identity.full_pid();
        let (index, generation) = decode_pid(pid);
        let slot = self.slots.get(index)?;
        (slot.used
            && !slot.registration_reserved
            && slot.cohort_identity == Some(identity)
            && slot.entry.cr3_phys == identity.root()
            && (index < RESERVED_PID_BOUND || slot.generation == generation))
            .then_some(slot.entry)
    }

    fn raw_root_owner_count_exact(&self, root: u64) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.used && !slot.registration_reserved && slot.entry.cr3_phys == root)
            .count()
    }

    pub(crate) fn root_owner_count(&self, cr3_phys: u64) -> usize {
        if cr3_phys == 0 {
            return 0;
        }
        self.slots
            .iter()
            .enumerate()
            .filter(|(index, slot)| {
                slot.entry.cr3_phys == cr3_phys
                    && proc_slot_visible_pid_exact(*index, slot).is_some()
            })
            .count()
    }

    pub(crate) fn other_pid_for_root(&self, pid: u32, cr3_phys: u64) -> Option<u32> {
        if cr3_phys == 0 {
            return None;
        }
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                (slot.entry.cr3_phys == cr3_phys)
                    .then(|| proc_slot_visible_pid_exact(index, slot))
                    .flatten()
            })
            .find(|candidate| *candidate != pid)
    }
}

impl Default for ProcTable {
    fn default() -> Self {
        Self::new()
    }
}

pub static PROC_TABLE: Mutex<ProcTable> = Mutex::new(ProcTable::new());

/// Keep this generation's slot unavailable until the caller finishes its
/// publication, even when teardown has already made the PID invisible.
pub(crate) fn with_deferred_slot_reuse<T>(
    pid: u32,
    publish: impl FnOnce() -> Result<T, ProcError>,
) -> Result<T, ProcError> {
    let hold = registration_core::DeferredSlotReuse::acquire(&mut PROC_TABLE.lock().slots, pid)
        .ok_or(ProcError::Busy)?;
    let result = publish();
    if !hold.finish(&mut PROC_TABLE.lock().slots) {
        proc_group_exit_preclaimed_fail_stop();
    }
    result
}

static AARCH_EXECUTION_GENERATION_SELECTOR_OWNERS_V1: Mutex<
    Vec<crate::proc::unpublished_generation::ExecutionGenerationSelectorOwnerV1>,
> = Mutex::new(Vec::new());

pub(crate) fn prepare_aarch_execution_generation_selector_v1(
    full_pid: u32,
) -> Result<
    crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
    crate::proc::unpublished_generation::GenerationCohortValidationErrorV1,
> {
    let cell = u16::try_from(pid_index(full_pid)).map_err(|_| {
        crate::proc::unpublished_generation::GenerationCohortValidationErrorV1::
            SelectorIdentityInvalid
    })?;
    let mut owners = AARCH_EXECUTION_GENERATION_SELECTOR_OWNERS_V1.lock();
    let owner_index = if let Some(index) = owners
        .iter()
        .position(|owner| owner.identity().cell() == cell)
    {
        index
    } else {
        owners.try_reserve_exact(1).map_err(|_| {
            crate::proc::unpublished_generation::GenerationCohortValidationErrorV1::CommitRecordBusy
        })?;
        let owner =
            crate::proc::unpublished_generation::reserve_execution_generation_selector_owner_exact(
                cell,
            )?;
        owners.push(owner);
        owners.len() - 1
    };
    crate::proc::unpublished_generation::prepare_execution_generation_selector_exact(
        &owners[owner_index],
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchHiddenProcSlotPublicationPhaseV1 {
    Hidden,
    VisibleRetained,
    Terminal,
}

const AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1: usize = 2;
type AarchInitialGenerationIdentityPairV1 =
    [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1];
type AarchInitialGenerationProcEntryPairV1 =
    [ProcEntry; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1];
type AarchInitialGenerationSlotIndexPairV1 =
    [usize; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1];
type AarchInitialGenerationCommitIdentityPairV1 =
    crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1,
    >;
type AarchHiddenInitialGenerationRuntimeCustodyPairV1 =
    [AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1];

fn aarch_initial_generation_pair_identities_are_exact(
    identities: AarchInitialGenerationIdentityPairV1,
) -> bool {
    registration_core::pair_identities_are_exact(identities)
}

fn aarch_hidden_proc_slot_pair_can_stage_exact(
    table: &ProcTable,
    identities: AarchInitialGenerationIdentityPairV1,
    entries: AarchInitialGenerationProcEntryPairV1,
) -> bool {
    registration_core::hidden_pair_can_stage_exact(&table.slots, identities, entries)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Exact ProcTable publication retained under one already-acquired table
/// writer guard across the common selector CAS.
///
/// The slot is `used` before the CAS, but its cohort identity makes every
/// ordinary reader return `None` until the matching selector admission is
/// current. CAS loss restores the original invisible registration reservation.
#[must_use = "hidden Proc slot publication must cross the selector or roll back exactly"]
struct AarchHiddenProcSlotPublicationV1 {
    table: Option<MutexGuard<'static, ProcTable>>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: AarchHiddenProcSlotPublicationPhaseV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchHiddenProcSlotPublicationV1 {
    fn stage_infallible(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        entry: ProcEntry,
    ) -> Self {
        let (index, generation) = decode_pid(identity.full_pid());
        let mut table = PROC_TABLE.lock();
        let Some(slot) = table.slots.get_mut(index) else {
            core::mem::forget(table);
            proc_group_exit_preclaimed_fail_stop();
        };
        if slot.used
            || !slot.registration_reserved
            || slot.retirement_reserved
            || slot.cohort_identity.is_some()
            || slot.generation != generation
            || entry.cr3_phys != identity.root()
            || entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
        {
            core::mem::forget(table);
            proc_group_exit_preclaimed_fail_stop();
        }
        slot.entry = entry;
        slot.cohort_identity = Some(identity);
        slot.registration_reserved = false;
        slot.used = true;
        Self {
            table: Some(table),
            identity,
            phase: AarchHiddenProcSlotPublicationPhaseV1::Hidden,
        }
    }

    fn rollback_hidden_infallible(mut self) {
        let (index, generation) = decode_pid(self.identity.full_pid());
        let valid = self
            .table
            .as_ref()
            .and_then(|table| table.slots.get(index))
            .is_some_and(|slot| {
                self.phase == AarchHiddenProcSlotPublicationPhaseV1::Hidden
                    && slot.used
                    && !slot.registration_reserved
                    && !slot.retirement_reserved
                    && slot.generation == generation
                    && slot.cohort_identity == Some(self.identity)
                    && slot.entry.cr3_phys == self.identity.root()
            })
            && crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_none();
        if !valid {
            self.phase = AarchHiddenProcSlotPublicationPhaseV1::Terminal;
            drop(self.table.take());
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = self
            .table
            .as_mut()
            .and_then(|table| table.slots.get_mut(index))
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        slot.entry = ProcEntry::new();
        slot.cohort_identity = None;
        slot.registration_reserved = true;
        slot.used = false;
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::Terminal;
    }

    /// Post-selector-CAS local transition under the retained writer guard.
    fn enter_visible_retained_ownership_infallible(&mut self) {
        let (index, _) = decode_pid(self.identity.full_pid());
        let table = self
            .table
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if self.phase != AarchHiddenProcSlotPublicationPhaseV1::Hidden
            || proc_slot_visible_pid_exact(
                index,
                table
                    .slots
                    .get(index)
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            ) != Some(self.identity.full_pid())
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::VisibleRetained;
    }

    /// The selector has made this CREATING slot visible. Keep the generation,
    /// address and creation owners, but release the table writer before any
    /// domain handoff can reacquire MappingLease (whose readers need Proc).
    fn finish_selector_publication_infallible(mut self) {
        if self.phase != AarchHiddenProcSlotPublicationPhaseV1::VisibleRetained
            || self.table.is_none()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::Terminal;
        drop(self.table.take());
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchHiddenProcSlotPublicationV1 {
    fn drop(&mut self) {
        if self.phase != AarchHiddenProcSlotPublicationPhaseV1::Terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Exact two-participant ProcTable publication under one writer guard.
///
/// Both reserved slots are revalidated before either is changed. The retained
/// guard prevents a second scalar `stage_infallible` from self-deadlocking and
/// keeps rollback or the post-CAS owner-only transition cohort-atomic.
#[must_use = "both hidden Proc slots must cross one selector or roll back together"]
struct AarchHiddenProcSlotPairPublicationV1 {
    table: Option<MutexGuard<'static, ProcTable>>,
    identities: AarchInitialGenerationIdentityPairV1,
    phase: AarchHiddenProcSlotPublicationPhaseV1,
}

impl AarchHiddenProcSlotPairPublicationV1 {
    fn stage_pair_with_retained_table_after_preflight_infallible(
        mut table: MutexGuard<'static, ProcTable>,
        identities: AarchInitialGenerationIdentityPairV1,
        entries: AarchInitialGenerationProcEntryPairV1,
        closed_gate: &AarchInitialGenerationPairClosedExecutionGateWitnessV1<'_>,
    ) -> Self {
        if !closed_gate.revalidate_exact()
            || closed_gate.identities() != identities
            || !aarch_hidden_proc_slot_pair_can_stage_exact(&table, identities, entries)
        {
            core::mem::forget(table);
            proc_group_exit_preclaimed_fail_stop();
        }
        if !registration_core::stage_hidden_pair_exact(&mut table.slots, identities, entries) {
            core::mem::forget(table);
            proc_group_exit_preclaimed_fail_stop();
        }
        let owner = Self {
            table: Some(table),
            identities,
            phase: AarchHiddenProcSlotPublicationPhaseV1::Hidden,
        };
        if !owner.hidden_exact() {
            core::mem::forget(owner);
            proc_group_exit_preclaimed_fail_stop();
        }
        owner
    }

    fn hidden_exact(&self) -> bool {
        self.phase == AarchHiddenProcSlotPublicationPhaseV1::Hidden
            && self.table.as_ref().is_some_and(|table| {
                registration_core::hidden_pair_exact(&table.slots, self.identities)
            })
    }

    /// Post-selector-CAS exactness while the local ProcTable owner is still
    /// retained in the hidden phase.
    ///
    /// `hidden_exact` deliberately requires the selector admission to be
    /// absent and therefore remains the pre-CAS/rollback predicate. This
    /// positive predicate is the sole bridge after the common selector CAS;
    /// it revalidates the same raw slots and requires each exact admission to
    /// expose the corresponding PID before either local owner advances.
    fn selector_published_hidden_exact(&self) -> bool {
        self.phase == AarchHiddenProcSlotPublicationPhaseV1::Hidden
            && self.table.as_ref().is_some_and(|table| {
                self.identities.iter().copied().all(|identity| {
                    let (index, generation) = decode_pid(identity.full_pid());
                    table.slots.get(index).is_some_and(|slot| {
                        slot.used
                            && !slot.registration_reserved
                            && !slot.retirement_reserved
                            && slot.generation == generation
                            && slot.cohort_identity == Some(identity)
                            && slot.entry.cr3_phys == identity.root()
                            && slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                            && proc_slot_visible_pid_exact(index, slot) == Some(identity.full_pid())
                    })
                })
            })
    }

    fn rollback_hidden_infallible(mut self) {
        if !self.hidden_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let table = self
            .table
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if !registration_core::rollback_hidden_pair_exact(&mut table.slots, self.identities) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::Terminal;
    }

    fn enter_visible_retained_ownership_infallible(&mut self) {
        if !self.selector_published_hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::VisibleRetained;
    }

    fn finish_runtime_handoff_infallible(mut self) {
        if self.phase != AarchHiddenProcSlotPublicationPhaseV1::VisibleRetained
            || self.table.is_none()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.phase = AarchHiddenProcSlotPublicationPhaseV1::Terminal;
        drop(self.table.take());
    }
}

impl Drop for AarchHiddenProcSlotPairPublicationV1 {
    fn drop(&mut self) {
        if self.phase != AarchHiddenProcSlotPublicationPhaseV1::Terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Invisible ProcTable reservation for one exact PID generation.
///
/// Context, scheduler, waitset, and optional MappingLease ownership are
/// claimed while the slot remains absent from `get_opt()`. Publication is the
/// final infallible step, so no execution path can observe a PID before every
/// generation-indexed kernel mechanism recognizes the same owner.
#[must_use = "registration reservations must be published or explicitly aborted"]
struct ProcTableRegistrationReservationV1<'a> {
    table: &'a Mutex<ProcTable>,
    pid: u32,
    entry: ProcEntry,
    address_identity:
        Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1>,
    execution_creation_admission: Option<
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionReservationV1,
    >,
    unpublished_user_tables: Option<crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1>,
    root_membership: crate::memory::mapping_lease::RootMemberRegistrationV1,
    finalized: bool,
}

impl ProcTableRegistrationReservationV1<'_> {
    fn prepare_root_member_publication(&mut self) -> Result<(), ProcError> {
        self.root_membership
            .prepare_publication_with(|ticket| {
                crate::memory::mapping_lease::prepare_root_member_publication(
                    ticket,
                    self.pid,
                    self.entry.cr3_phys,
                )
            })
            .map_err(|_| ProcError::Busy)
    }

    fn root_member_publication_is_ready(&self) -> bool {
        self.root_membership
            .publication_ready(self.pid, self.entry.cr3_phys)
    }

    const fn pid(&self) -> u32 {
        self.pid
    }

    const fn entry(&self) -> ProcEntry {
        self.entry
    }

    fn planned_address_identity(
        &self,
    ) -> Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1> {
        self.address_identity
            .as_ref()
            .map(|writer| writer.planned_identity())
    }

    fn unpublished_transfer_is_current(&self) -> bool {
        self.planned_address_identity().is_some_and(|identity| {
            self.unpublished_user_tables.as_ref().is_some_and(|owner| {
                let tables = owner.tables();
                owner.matches_proc_transfer_identity(identity)
                    && self.entry.cr3_phys == tables.l0_phys
                    && self.entry.l2_low_phys == tables.l2_low_phys
                    && self.entry.l2_userhi_phys == tables.l2_userhi_phys
                    && self.entry.l2_userhi13_phys == tables.l2_userhi13_phys
                    && self.entry.l2_private_phys == tables.l2_private_phys
            })
        })
    }

    fn replace_initial_creating_entry(&mut self, entry: ProcEntry) -> Result<(), ProcError> {
        if self.finalized
            || self.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || self.entry.cr3_phys == 0
            || self.entry.cr3_phys != entry.cr3_phys
        {
            return Err(ProcError::Busy);
        }
        self.entry = entry;
        Ok(())
    }

    fn attach_unpublished_user_tables(
        &mut self,
        owner: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) -> Result<
        (),
        (
            ProcError,
            crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
        ),
    > {
        let tables = owner.tables();
        if self.finalized
            || !core::ptr::eq(self.table, &PROC_TABLE)
            || self.unpublished_user_tables.is_some()
            || self.entry.cr3_phys != tables.l0_phys
            || self.entry.l2_low_phys != tables.l2_low_phys
            || self.entry.l2_userhi_phys != tables.l2_userhi_phys
            || self.entry.l2_userhi13_phys != tables.l2_userhi13_phys
            || self.entry.l2_private_phys != tables.l2_private_phys
        {
            return Err((ProcError::Busy, owner));
        }
        self.unpublished_user_tables = Some(owner);
        Ok(())
    }

    fn unpublished_user_tables_mut(
        &mut self,
    ) -> Option<&mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1> {
        self.unpublished_user_tables.as_mut()
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn take_unpublished_user_tables_for_cohort(
        &mut self,
    ) -> Result<crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1, ProcError> {
        if self.finalized
            || !core::ptr::eq(self.table, &PROC_TABLE)
            || self.address_identity.is_none()
            || self.execution_creation_admission.is_none()
        {
            return Err(ProcError::Busy);
        }
        self.unpublished_user_tables.take().ok_or(ProcError::Busy)
    }

    fn bind_registration_cohort_exact(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<
        (
            crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
            crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
        ),
        ProcError,
    > {
        if self.finalized
            || self.pid != identity.full_pid()
            || self.entry.cr3_phys != identity.root()
            || self.unpublished_user_tables.is_some()
            || self.root_membership.has_custody()
        {
            return Err(ProcError::Busy);
        }
        let writer = self.address_identity.take().ok_or(ProcError::Busy)?;
        let address = match crate::proc::execution_address_identity::bind_cohort_registration_exact(
            writer, identity,
        ) {
            Ok(address) => address,
            Err(writer) => {
                self.address_identity = Some(writer);
                return Err(ProcError::Busy);
            }
        };
        let admission = match self.execution_creation_admission.take() {
            Some(admission) => admission,
            None => {
                drop(address);
                return Err(ProcError::Busy);
            }
        };
        match crate::sched::execution_retirement::bind_cohort_creation_admission_exact(
            admission, identity,
        ) {
            Ok(admission) => Ok((address, admission)),
            Err(admission) => {
                self.execution_creation_admission = Some(admission);
                drop(address);
                Err(ProcError::Busy)
            }
        }
    }

    fn finish_pair_hidden_handoff_under_retained_table_infallible(
        mut self,
        table: &ProcTable,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (index, generation) = decode_pid(identity.full_pid());
        let slot_exact = table.slots.get(index).is_some_and(|slot| {
            slot.used
                && !slot.registration_reserved
                && !slot.retirement_reserved
                && slot.generation == generation
                && slot.cohort_identity == Some(identity)
                && slot.entry.cr3_phys == identity.root()
                && slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
        });
        if self.finalized
            || !core::ptr::eq(self.table, &PROC_TABLE)
            || self.pid != identity.full_pid()
            || self.entry.cr3_phys != identity.root()
            || self.address_identity.is_some()
            || self.execution_creation_admission.is_some()
            || self.unpublished_user_tables.is_some()
            || self.root_membership.has_custody()
            || !slot_exact
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.finalized = true;
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Consume only the local registration owner after its exact Proc slot and
    /// external mirror custodies have crossed the common selector.
    fn finish_cohort_registration_handoff_infallible(mut self) {
        if self.finalized
            || !core::ptr::eq(self.table, &PROC_TABLE)
            || self.address_identity.is_some()
            || self.execution_creation_admission.is_some()
            || self.unpublished_user_tables.is_some()
            || self.root_membership.has_custody()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.finalized = true;
    }

    /// Initial-image publication keeps the exact address identity pinned
    /// before the Proc slot becomes visible.  This is intentionally separate
    /// from normal registration: a creation transaction must never expose a
    /// mutable address-space window between Proc publication and pinning.
    fn publish_initial_creating_infallible(
        mut self,
        cap_table: crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1,
        initial_export: Option<
            crate::protected_endpoint::initial_export::PreparedInitialImageExportBundleV1,
        >,
    ) -> (
        u32,
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) {
        if !self.root_member_publication_is_ready()
            || !abi::proc::exact_pid_identity_is_valid_v1(self.pid)
            || self.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || self.entry.cr3_phys == 0
            || !crate::arch::aarch64::usermode::context::context_generation_is_exact(self.pid)
            || crate::arch::aarch64::usermode::context::context_generation_is_locally_published_exact(
                self.pid,
            )
            || !crate::sched::arch::pid_state_generation_is_reserved_exact(self.pid)
            || !crate::sched::config::generation_claim_is_exact(self.pid)
            || !crate::sched::waitset::generation_claim_is_exact(self.pid)
            || !crate::cap::table::generation_claim_is_exact(self.pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let address_identity = self
            .address_identity
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let planned_identity = address_identity.planned_identity();
        if planned_identity.pid != self.pid || planned_identity.root != self.entry.cr3_phys {
            proc_group_exit_preclaimed_fail_stop();
        }
        let unpublished = self
            .unpublished_user_tables
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let transfer = match unpublished.prepare_proc_transfer(planned_identity) {
            Ok(transfer) => transfer,
            Err(unpublished) => {
                core::mem::forget(unpublished);
                proc_group_exit_preclaimed_fail_stop();
            }
        };
        // Publish the universal identity while the Proc slot is still
        // invisible, then acquire the non-Copy exact pin before any observer
        // can address the target through ProcTable.
        address_identity.commit_infallible();
        let address_pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                planned_identity,
            )
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let published_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.pid,
            )
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        transfer.commit_after_proc_identity_publication_infallible(published_identity);
        if let Some(export) = initial_export {
            export.publish_creating_infallible(
                &address_pin,
                self.execution_creation_admission
                    .as_ref()
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            );
        }
        if !crate::arch::aarch64::usermode::context::publish_context_generation(self.pid)
            || !crate::sched::config::publish_generation(self.pid)
            || !crate::sched::waitset::publish_pid(self.pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        cap_table
            .publish_initial_image_exact(self.pid)
            .unwrap_or_else(|owner| {
                core::mem::forget(owner);
                proc_group_exit_preclaimed_fail_stop();
            });
        if !crate::sched::arch::pid_state_registration_ready_exact(self.pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut table = self.table.lock();
        if !table.publish_reserved_registration(self.pid, self.entry) {
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(table);
        crate::sched::arch::publish_pid_state_generation_infallible(self.pid);
        self.execution_creation_admission
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .publish_infallible(self.entry.creation_phase);
        self.root_membership.commit_after_proc_visible_infallible();
        self.finalized = true;
        (self.pid, address_pin)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Publish a shared-root clone in `CREATING` state. The universal address
    /// identity is committed and pinned before Proc visibility, while the
    /// creation-admission mirror remains closed to execution introduction.
    fn publish_shared_creating_infallible(
        mut self,
    ) -> (
        u32,
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) {
        if !self.root_member_publication_is_ready()
            || !abi::proc::exact_pid_identity_is_valid_v1(self.pid)
            || self.entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || self.entry.cr3_phys == 0
            || self.unpublished_user_tables.is_some()
            || !crate::arch::aarch64::usermode::context::context_generation_is_exact(self.pid)
            || crate::arch::aarch64::usermode::context::context_generation_is_locally_published_exact(
                self.pid,
            )
            || !crate::sched::arch::pid_state_generation_is_reserved_exact(self.pid)
            || !crate::sched::config::generation_claim_is_exact(self.pid)
            || !crate::sched::waitset::generation_claim_is_exact(self.pid)
            || !crate::cap::table::generation_claim_is_exact(self.pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let address_identity = self
            .address_identity
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let planned_identity = address_identity.planned_identity();
        if planned_identity.pid != self.pid || planned_identity.root != self.entry.cr3_phys {
            proc_group_exit_preclaimed_fail_stop();
        }
        address_identity.commit_infallible();
        let address_pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                planned_identity,
            )
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if !crate::arch::aarch64::usermode::context::publish_context_generation(self.pid)
            || !crate::sched::config::publish_generation(self.pid)
            || !crate::sched::waitset::publish_pid(self.pid)
            || !crate::cap::table::publish_generation(self.pid)
            || !crate::sched::arch::pid_state_registration_ready_exact(self.pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut table = self.table.lock();
        if !table.publish_reserved_registration(self.pid, self.entry) {
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(table);
        crate::sched::arch::publish_pid_state_generation_infallible(self.pid);
        self.execution_creation_admission
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .publish_infallible(self.entry.creation_phase);
        self.root_membership.commit_after_proc_visible_infallible();
        self.finalized = true;
        (self.pid, address_pin)
    }

    fn abort_inner(&mut self) {
        if self.finalized {
            return;
        }
        // Both external exact-generation owners must become absent before the
        // Proc slot can be reused. Reversing this order would let a recycled
        // full PID collide with a stale registration/admission owner.
        drop(self.execution_creation_admission.take());
        drop(self.address_identity.take());
        if !self.table.lock().abort_reserved_registration(self.pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.finalized = true;
        if let Some(unpublished) = self.unpublished_user_tables.take() {
            if let Err(unpublished) = unpublished.reclaim_unpublished() {
                core::mem::forget(unpublished);
                proc_group_exit_preclaimed_fail_stop();
            }
        }
        // Keep the pending root alive until every previous rollback, including
        // unpublished hierarchy reclaim, has completed.
        drop(core::mem::take(&mut self.root_membership));
    }

    fn abort(mut self) {
        self.abort_inner();
    }
}

impl Drop for ProcTableRegistrationReservationV1<'_> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[must_use = "process retirement reservation must be aborted or finalized after slot clear"]
struct ProcTableReleaseReservationV1<'a> {
    table: &'a Mutex<ProcTable>,
    pid: u32,
    finalized: bool,
}

impl ProcTableReleaseReservationV1<'_> {
    fn abort_inner(&mut self) {
        if self.finalized {
            return;
        }
        let (index, generation) = decode_pid(self.pid);
        let mut table = self.table.lock();
        let Some(slot) = table.slots.get_mut(index) else {
            proc_group_exit_preclaimed_fail_stop();
        };
        if !slot.used
            || !slot.retirement_reserved
            || (index >= RESERVED_PID_BOUND && slot.generation != generation)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        slot.retirement_reserved = false;
        self.finalized = true;
    }

    fn abort(mut self) {
        self.abort_inner();
    }

    fn finalize_after_slot_clear(mut self) {
        self.finalized = true;
    }
}

impl Drop for ProcTableReleaseReservationV1<'_> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

fn reserve_proc_table_release<'a>(
    table: &'a Mutex<ProcTable>,
    pid: u32,
) -> Result<ProcTableReleaseReservationV1<'a>, ProcError> {
    let (index, generation) = decode_pid(pid);
    let mut table_guard = table.lock();
    table_guard.ensure_pid_mutable(pid)?;
    if crate::proc::aarch_registration_core::retirement_child(&table_guard.slots, pid).is_some() {
        return Err(ProcError::Busy);
    }
    let Some(slot) = table_guard.slots.get_mut(index) else {
        return Err(ProcError::InvalidPid);
    };
    if !slot.used
        || slot.retirement_reserved
        || (index >= RESERVED_PID_BOUND && slot.generation != generation)
    {
        return Err(ProcError::Busy);
    }
    slot.retirement_reserved = true;
    drop(table_guard);
    Ok(ProcTableReleaseReservationV1 {
        table,
        pid,
        finalized: false,
    })
}

fn reserve_proc_table_registration<'a>(
    table: &'a Mutex<ProcTable>,
    pid: u32,
    entry: ProcEntry,
) -> Result<ProcTableRegistrationReservationV1<'a>, ProcError> {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
    {
        return Err(ProcError::InvalidPid);
    }
    let production = core::ptr::eq(table, &PROC_TABLE);
    let address_identity = if production {
        Some(
            crate::proc::execution_address_identity::prepare_registration(pid, entry.cr3_phys)
                .ok_or(ProcError::Busy)?,
        )
    } else {
        None
    };
    table.lock().reserve_registration_slot(pid, entry)?;
    let execution_creation_admission = if production {
        match crate::sched::execution_retirement::reserve_creation_admission(pid) {
            Ok(admission) => Some(admission),
            Err(_) => {
                drop(address_identity);
                if !table.lock().abort_reserved_registration(pid) {
                    proc_group_exit_preclaimed_fail_stop();
                }
                return Err(ProcError::Busy);
            }
        }
    } else {
        None
    };
    let mut reservation = ProcTableRegistrationReservationV1 {
        table,
        pid,
        entry,
        address_identity,
        execution_creation_admission,
        unpublished_user_tables: None,
        root_membership: crate::memory::mapping_lease::RootMemberRegistrationV1::default(),
        finalized: false,
    };
    if production && entry.cr3_phys != 0 {
        let ticket =
            crate::memory::mapping_lease::prepare_root_member_introduction(pid, entry.cr3_phys)
                .map_err(|_| ProcError::Busy)?;
        reservation.root_membership =
            crate::memory::mapping_lease::RootMemberRegistrationV1::new(ticket);
    }
    Ok(reservation)
}

fn reserve_proc_table_alloc_registration_with_entry<'a>(
    table: &'a Mutex<ProcTable>,
    entry: ProcEntry,
) -> Result<ProcTableRegistrationReservationV1<'a>, ProcError> {
    if !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase) {
        return Err(ProcError::InvalidPid);
    }
    let pid = table.lock().reserve_alloc_registration_slot()?;
    adopt_reserved_proc_table_registration(table, pid, entry)
}

/// Completes the registration of a PID slot the caller already holds
/// `registration_reserved`. Every failure releases exactly that slot.
fn adopt_reserved_proc_table_registration<'a>(
    table: &'a Mutex<ProcTable>,
    pid: u32,
    entry: ProcEntry,
) -> Result<ProcTableRegistrationReservationV1<'a>, ProcError> {
    if !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase) {
        if !table.lock().abort_reserved_registration(pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::InvalidPid);
    }
    let production = core::ptr::eq(table, &PROC_TABLE);
    let address_identity = if production {
        match crate::proc::execution_address_identity::prepare_registration(pid, entry.cr3_phys) {
            Some(address_identity) => Some(address_identity),
            None => {
                if !table.lock().abort_reserved_registration(pid) {
                    proc_group_exit_preclaimed_fail_stop();
                }
                return Err(ProcError::Busy);
            }
        }
    } else {
        None
    };
    let execution_creation_admission = if production {
        match crate::sched::execution_retirement::reserve_creation_admission(pid) {
            Ok(admission) => Some(admission),
            Err(_) => {
                drop(address_identity);
                if !table.lock().abort_reserved_registration(pid) {
                    proc_group_exit_preclaimed_fail_stop();
                }
                return Err(ProcError::Busy);
            }
        }
    } else {
        None
    };
    let mut reservation = ProcTableRegistrationReservationV1 {
        table,
        pid,
        entry,
        address_identity,
        execution_creation_admission,
        unpublished_user_tables: None,
        root_membership: crate::memory::mapping_lease::RootMemberRegistrationV1::default(),
        finalized: false,
    };
    if production && entry.cr3_phys != 0 {
        let ticket =
            crate::memory::mapping_lease::prepare_root_member_introduction(pid, entry.cr3_phys)
                .map_err(|_| ProcError::Busy)?;
        reservation.root_membership =
            crate::memory::mapping_lease::RootMemberRegistrationV1::new(ticket);
    }
    Ok(reservation)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn first_retirement_child_excluding(parent: u32, except: &[u32]) -> Option<u32> {
    crate::proc::aarch_registration_core::retirement_child_excluding(
        &PROC_TABLE.lock().slots,
        parent,
        except,
    )
}

/// Kernel-retained permission to quiesce one exact child when its owner
/// tears it down. Only the owner of the child's unpublished PID reservation
/// can obtain this handle. It is never reconstructed from a PID lookup.
pub(crate) struct ClonePeerRetirementV1 {
    pid: u32,
}

impl ClonePeerRetirementV1 {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn current_address(
        &self,
    ) -> Option<crate::sched::execution_retirement_core::RetiringAddressIdentityV2> {
        let entry = PROC_TABLE.lock().get_opt(self.pid)?;
        if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED {
            return None;
        }
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(self.pid)?;
        (root != 0 && incarnation != 0 && entry.cr3_phys == root).then(|| {
            crate::sched::execution_retirement_core::RetiringAddressIdentityV2::new(
                root,
                incarnation,
                false,
            )
        })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Closed clone-child PID reserved at the parent's capture, before any
/// address space exists. The slot stays `registration_reserved` and invisible
/// to `get_opt()` across the endpoint round trip, so the offer can name the
/// exact full PID; only the clone build adopts it, and every other exit
/// releases it.
#[must_use = "a captured clone-child PID must be adopted by its build or aborted"]
pub(crate) struct ProcCloneChildPidReservationV1<'a> {
    table: &'a Mutex<ProcTable>,
    pid: u32,
    finalized: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl<'a> ProcCloneChildPidReservationV1<'a> {
    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn retain_peer_retirement_handle(&self) -> ClonePeerRetirementV1 {
        ClonePeerRetirementV1 { pid: self.pid }
    }

    pub(crate) fn bind_retirement_parent(&self, parent: u32) -> Result<(), ProcError> {
        let mut table = self.table.lock();
        table.ensure_pid_mutable(parent)?;
        if !crate::proc::aarch_registration_core::bind_retirement_parent(
            &mut table.slots,
            self.pid,
            parent,
        ) {
            return Err(ProcError::Busy);
        }
        Ok(())
    }

    fn adopt(
        mut self,
        entry: ProcEntry,
    ) -> Result<ProcTableRegistrationReservationV1<'a>, ProcError> {
        self.finalized = true;
        adopt_reserved_proc_table_registration(self.table, self.pid, entry)
    }

    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if self.finalized {
            return;
        }
        self.finalized = true;
        if !self.table.lock().abort_reserved_registration(self.pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for ProcCloneChildPidReservationV1<'_> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn reserve_clone_child_pid_in(
    table: &Mutex<ProcTable>,
) -> Result<ProcCloneChildPidReservationV1<'_>, ProcError> {
    let pid = table.lock().reserve_alloc_registration_slot()?;
    Ok(ProcCloneChildPidReservationV1 {
        table,
        pid,
        finalized: false,
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn reserve_clone_child_pid() -> Result<ProcCloneChildPidReservationV1<'static>, ProcError>
{
    reserve_clone_child_pid_in(&PROC_TABLE)
}

#[cold]
#[track_caller]
pub(crate) fn proc_group_exit_preclaimed_fail_stop() -> ! {
    // The recorded site is the compiler-carried caller, even when multiple
    // failure branches share a final machine-code call. The primitive never
    // looks up Proc/context identity: the caller may hold those domain locks.
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::GroupExitPreclaimed,
        &[],
    )
}

static CORE_CURRENT_PID: [AtomicU32; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicU32::new(0) }; crate::arch::aarch64::cpu::MAX_CORE];

pub fn pid_index(pid: u32) -> usize {
    (pid & PID_INDEX_MASK) as usize
}

pub fn is_reserved_pid(pid: u32) -> bool {
    pid_index(pid) < RESERVED_PID_BOUND
}

pub fn decode_pid(pid: u32) -> (usize, u16) {
    let idx = (pid & PID_INDEX_MASK) as usize;
    let generation = ((pid >> PID_INDEX_BITS) & ((1 << PID_GENERATION_BITS) - 1)) as u16;
    (idx, generation)
}

pub fn active_pid_for_index(index: usize) -> Option<u32> {
    let tbl = PROC_TABLE.lock();
    let slot = tbl.slots.get(index)?;
    proc_slot_visible_pid_exact(index, slot)
}

pub fn try_active_pid_for_index(index: usize) -> Option<u32> {
    active_pid_for_index(index)
}

static CORE_CURRENT_PID_INITIALIZED: [AtomicBool; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicBool::new(false) }; crate::arch::aarch64::cpu::MAX_CORE];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CurrentPidBootstrapErrorV1 {
    InvalidCore,
    WrongCore,
    InvalidPid,
    AlreadyInitialized,
    UnexpectedCurrentPid,
}

pub(crate) fn initialize_boot_current_pid(pid: u32) -> Result<(), CurrentPidBootstrapErrorV1> {
    let core = crate::arch::aarch64::cpu::current_core_id();
    if core != 0 || pid == 0 {
        return Err(if pid == 0 {
            CurrentPidBootstrapErrorV1::InvalidPid
        } else {
            CurrentPidBootstrapErrorV1::WrongCore
        });
    }
    initialize_current_pid_slot(core, pid)
}

pub(crate) fn initialize_secondary_current_pid_empty(
    core: usize,
) -> Result<(), CurrentPidBootstrapErrorV1> {
    if core == 0 || core >= crate::arch::aarch64::cpu::MAX_CORE {
        return Err(CurrentPidBootstrapErrorV1::InvalidCore);
    }
    if crate::arch::aarch64::cpu::current_core_id() != core {
        return Err(CurrentPidBootstrapErrorV1::WrongCore);
    }
    initialize_current_pid_slot(core, 0)
}

fn initialize_current_pid_slot(core: usize, pid: u32) -> Result<(), CurrentPidBootstrapErrorV1> {
    let slot = CORE_CURRENT_PID
        .get(core)
        .ok_or(CurrentPidBootstrapErrorV1::InvalidCore)?;
    if slot.load(Ordering::Acquire) != 0 {
        return Err(CurrentPidBootstrapErrorV1::UnexpectedCurrentPid);
    }
    CORE_CURRENT_PID_INITIALIZED[core]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| CurrentPidBootstrapErrorV1::AlreadyInitialized)?;
    slot.store(pid, Ordering::Release);
    crate::sched::arch::account_current_change(core, 0, pid);
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompareExchangeCurrentPidErrorV1 {
    CoreOutOfRange,
    Mismatch { observed_pid: u32 },
}

/// Perform one exact current-PID transition without clamping the core index.
pub(crate) fn compare_exchange_current_pid_for_core(
    core: usize,
    expected_pid: u32,
    new_pid: u32,
) -> Result<(), CompareExchangeCurrentPidErrorV1> {
    let slot = CORE_CURRENT_PID
        .get(core)
        .ok_or(CompareExchangeCurrentPidErrorV1::CoreOutOfRange)?;
    slot.compare_exchange(expected_pid, new_pid, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| {
            // The predecessor may already have a run-queue row for other cores.
            if expected_pid != new_pid {
                crate::sched::arch::account_current_change(core, expected_pid, new_pid);
                crate::sched::arch::publish_released_current(expected_pid);
            }
        })
        .map_err(|observed_pid| CompareExchangeCurrentPidErrorV1::Mismatch { observed_pid })
}

/// Post-frontier exact publication. The caller has already installed the
/// target context and cannot recover by returning to the old executor.
pub(crate) fn publish_current_pid_exact_infallible(
    core: usize,
    expected_pid: u32,
    target_pid: u32,
) {
    if target_pid == 0
        || compare_exchange_current_pid_for_core(core, expected_pid, target_pid).is_err()
    {
        proc_group_exit_preclaimed_fail_stop();
    }
}

pub fn current_pid_for_core(core: usize) -> Option<u32> {
    let pid = CORE_CURRENT_PID.get(core)?.load(Ordering::Acquire);
    if pid == 0 { None } else { Some(pid) }
}

pub fn current_pid() -> Option<u32> {
    let core = crate::arch::aarch64::cpu::current_core_id();
    current_pid_for_core(core)
}

pub(crate) fn validate_same_current_introduction_infallible(
    guard: &crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
) {
    let core = crate::arch::aarch64::cpu::current_core_id();
    let pid = guard.pid();
    if pid == 0 || current_pid_for_core(core) != Some(pid) {
        proc_group_exit_preclaimed_fail_stop();
    }
    let entry = PROC_TABLE
        .lock()
        .get_opt(pid)
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    if entry.cr3_phys == 0 {
        proc_group_exit_preclaimed_fail_stop();
    }
    let current_root = crate::arch::aarch64::paging::ttbr_base(unsafe {
        crate::arch::aarch64::paging::read_ttbr0()
    });
    if crate::arch::aarch64::paging::ttbr_base(entry.cr3_phys) != current_root {
        proc_group_exit_preclaimed_fail_stop();
    }
    if current_pid_for_core(core) != Some(pid) {
        proc_group_exit_preclaimed_fail_stop();
    }
}

pub fn clear_current_pid() {
    let core = crate::arch::aarch64::cpu::current_core_id();
    let released = CORE_CURRENT_PID[core].swap(0, Ordering::AcqRel);
    crate::sched::arch::account_current_change(core, released, 0);
    crate::sched::arch::publish_released_current(released);
}

fn rollback_pid_runtime_generation_claim(pid: u32, cap_table_claimed: bool) {
    if cap_table_claimed && !crate::cap::table::rollback_generation_claim(pid) {
        proc_group_exit_preclaimed_fail_stop();
    }
    if !crate::sched::waitset::rollback_pid_claim(pid)
        || !crate::sched::arch::rollback_pid_state_generation_claim(pid)
        || !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(pid)
    {
        proc_group_exit_preclaimed_fail_stop();
    }
}

/// Move-only ownership of the unpublished context/scheduler/waitset
/// generation claims for one exact PID. A copied PID is not rollback or
/// publication authority.
#[must_use = "runtime generation claims must publish with the exact Proc or roll back"]
pub(crate) struct AarchUnpublishedRuntimeClaimsOwnerV1 {
    pid: u32,
    active: bool,
}

impl AarchUnpublishedRuntimeClaimsOwnerV1 {
    fn matches_exact(&self, pid: u32) -> bool {
        self.active
            && self.pid == pid
            && crate::arch::aarch64::usermode::context::context_generation_is_exact(pid)
            && crate::sched::arch::pid_state_generation_is_reserved_exact(pid)
            && crate::sched::config::generation_claim_is_exact(pid)
            && crate::sched::waitset::generation_claim_is_exact(pid)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn transfer_to_registration_publication_infallible(
        mut self,
        cap_table: AarchUnpublishedCapTableClaimOwnerV1,
    ) {
        if !self.matches_exact(self.pid) || !cap_table.matches_exact(self.pid) {
            core::mem::forget(self);
            core::mem::forget(cap_table);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut cap_table = cap_table;
        self.active = false;
        cap_table.active = false;
    }
}

impl Drop for AarchUnpublishedRuntimeClaimsOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if !crate::sched::waitset::rollback_pid_claim(self.pid)
            || !crate::sched::arch::rollback_pid_state_generation_claim(self.pid)
            || !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(self.pid)
        {
            self.active = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        self.active = false;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Separate move-only CapTable generation reservation used by the common
/// five-owner unpublished-generation bundle.
#[must_use = "CapTable generation claim must publish with the exact Proc or roll back"]
pub(crate) struct AarchUnpublishedCapTableClaimOwnerV1 {
    pid: u32,
    active: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchUnpublishedCapTableClaimOwnerV1 {
    fn matches_exact(&self, pid: u32) -> bool {
        self.active && self.pid == pid && crate::cap::table::generation_claim_is_exact(pid)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchUnpublishedCapTableClaimOwnerV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if !crate::cap::table::rollback_generation_claim(self.pid) {
            self.active = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        self.active = false;
    }
}

#[must_use = "runtime cohort custodies must cross the selector or roll back together"]
struct AarchRuntimeGenerationCohortCustodiesV1 {
    context: crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    cap_table: crate::cap::table::CapTableCohortGenerationCustodyV1,
    scheduler: crate::sched::arch::AarchPidStateCohortCustodyV1,
}

impl AarchRuntimeGenerationCohortCustodiesV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn bind_exact(
        mut runtime: AarchUnpublishedRuntimeClaimsOwnerV1,
        mut cap_table: AarchUnpublishedCapTableClaimOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<Self, ProcError> {
        let pid = identity.full_pid();
        if !runtime.matches_exact(pid) || !cap_table.matches_exact(pid) {
            return Err(ProcError::Busy);
        }
        runtime.active = false;
        cap_table.active = false;

        let Some(context) =
            crate::arch::aarch64::usermode::context::bind_context_generation_cohort_exact(identity)
        else {
            rollback_pid_runtime_generation_claim(pid, true);
            return Err(ProcError::Busy);
        };
        let Some(scheduler) = crate::sched::arch::bind_pid_state_generation_cohort_exact(identity)
        else {
            drop(context);
            if !crate::cap::table::rollback_generation_claim(pid)
                || !crate::sched::waitset::rollback_pid_claim(pid)
                || !crate::sched::arch::rollback_pid_state_generation_claim(pid)
            {
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        let Some(config) = crate::sched::config::bind_cohort_generation_claim_exact(identity)
        else {
            // Config rollback still requires the exact PID_STATE owner.
            // Keep scheduler/context until every unbound child is returned.
            if let Err(dependencies) =
                crate::proc::unpublished_generation::rollback_claims_before_dependency_drop_v1(
                    (scheduler, context),
                    || {
                        crate::cap::table::rollback_generation_claim(pid)
                            && crate::sched::waitset::rollback_pid_claim(pid)
                            && crate::sched::config::rollback_generation_claim(pid)
                    },
                )
            {
                core::mem::forget(dependencies);
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        let Some(waitset) = crate::sched::waitset::bind_cohort_generation_claim_exact(identity)
        else {
            drop(config);
            drop(scheduler);
            drop(context);
            if !crate::cap::table::rollback_generation_claim(pid)
                || !crate::sched::waitset::rollback_pid_claim(pid)
            {
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        let Some(cap_table) = crate::cap::table::bind_cohort_generation_claim_exact(identity)
        else {
            drop(waitset);
            drop(config);
            drop(scheduler);
            drop(context);
            if !crate::cap::table::rollback_generation_claim(pid) {
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        Ok(Self {
            context,
            config,
            waitset,
            cap_table,
            scheduler,
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn finish_hidden_staging_infallible(self) -> Self {
        let Self {
            context,
            config,
            waitset,
            cap_table,
            scheduler,
        } = self;
        let context = context.finish_hidden_staging_infallible();
        let config = config.finish_hidden_staging_infallible();
        let waitset = waitset.finish_hidden_staging_infallible();
        let cap_table = cap_table.finish_hidden_staging_infallible();
        let scheduler_witness = scheduler
            .prepare_hidden_registration_witness_exact(&context, &config, &waitset)
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let scheduler = scheduler.finish_hidden_staging_infallible(scheduler_witness);
        Self {
            context,
            config,
            waitset,
            cap_table,
            scheduler,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn enter_visible_retained_ownership_infallible(&mut self) {
        self.scheduler.enter_visible_retained_ownership_infallible();
        self.context.enter_visible_retained_ownership_infallible();
        self.config.enter_visible_retained_ownership_infallible();
        self.waitset.enter_visible_retained_ownership_infallible();
        self.cap_table.enter_visible_retained_ownership_infallible();
    }

    fn finish_after_terminal_infallible(self) {
        let Self {
            context,
            config,
            waitset,
            cap_table,
            scheduler,
        } = self;
        cap_table.finish_after_terminal_infallible();
        waitset.finish_after_terminal_infallible();
        config.finish_after_terminal_infallible();
        context.finish_after_terminal_infallible();
        scheduler.finish_after_terminal_infallible();
    }
}

fn claim_aarch_runtime_generation_without_cap_table(
    pid: u32,
) -> Result<AarchUnpublishedRuntimeClaimsOwnerV1, ProcError> {
    if !crate::arch::aarch64::usermode::context::claim_context_generation(pid) {
        return Err(ProcError::Busy);
    }
    if !crate::sched::arch::claim_pid_state_generation(pid) {
        if !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::Busy);
    }
    if crate::sched::waitset::claim_pid(pid)
        != crate::sched::waitset::WaitsetClaimOutcomeV1::Claimed
    {
        if !crate::sched::arch::rollback_pid_state_generation_claim(pid)
            || !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::Busy);
    }
    Ok(AarchUnpublishedRuntimeClaimsOwnerV1 { pid, active: true })
}

/// One AArch64 initial pair member's namespace and runtime-domain custody.
///
/// CapTable custody is deliberately absent: the exact pair-wide CapTable
/// owner is retained by `ProtectedEndpointCommonPairAuxiliaryCustodyV1`.
#[must_use = "pair-member runtime custody must publish or roll back without scalar CapTable custody"]
struct AarchRuntimeGenerationPairMemberCohortCustodiesV1 {
    // Drop namespace before config can release this unpublished full PID.
    namespace: crate::namespace::UnpublishedNamespaceRootBindingCustodyV1,
    context: crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    scheduler: crate::sched::arch::AarchPidStateCohortCustodyV1,
}

impl AarchRuntimeGenerationPairMemberCohortCustodiesV1 {
    fn bind_exact(
        mut runtime: AarchUnpublishedRuntimeClaimsOwnerV1,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<Self, ProcError> {
        let pid = identity.full_pid();
        if !runtime.matches_exact(pid) {
            return Err(ProcError::Busy);
        }
        runtime.active = false;
        let Some(context) =
            crate::arch::aarch64::usermode::context::bind_context_generation_cohort_exact(identity)
        else {
            rollback_pid_runtime_generation_claim(pid, false);
            return Err(ProcError::Busy);
        };
        let Some(scheduler) = crate::sched::arch::bind_pid_state_generation_cohort_exact(identity)
        else {
            drop(context);
            if !crate::sched::waitset::rollback_pid_claim(pid)
                || !crate::sched::arch::rollback_pid_state_generation_claim(pid)
            {
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        let Some(config) = crate::sched::config::bind_cohort_generation_claim_exact(identity)
        else {
            // Config rollback still requires the exact PID_STATE owner.
            // Keep scheduler/context until every unbound child is returned.
            if let Err(dependencies) =
                crate::proc::unpublished_generation::rollback_claims_before_dependency_drop_v1(
                    (scheduler, context),
                    || {
                        crate::sched::waitset::rollback_pid_claim(pid)
                            && crate::sched::config::rollback_generation_claim(pid)
                    },
                )
            {
                core::mem::forget(dependencies);
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        let Some(waitset) = crate::sched::waitset::bind_cohort_generation_claim_exact(identity)
        else {
            drop(config);
            drop(scheduler);
            drop(context);
            if !crate::sched::waitset::rollback_pid_claim(pid) {
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        };
        // The initial pair profile selects root for both endpoint members.
        // Stage before the common selector; never repair namespace after dispatch.
        let namespace =
            crate::namespace::stage_unpublished_root_namespace_binding_exact_v1(identity)
                .ok_or(ProcError::Busy)?;
        Ok(Self {
            namespace,
            context,
            config,
            waitset,
            scheduler,
        })
    }

    fn identity_is_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.namespace.identity() == identity
            && self.namespace.revalidate_hidden_or_visible_exact()
            && self.context.identity() == identity
            && self.config.identity() == identity
            && self.waitset.identity() == identity
            && self.scheduler.identity() == identity
    }

    fn finish_hidden_staging_infallible(
        self,
    ) -> AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1 {
        let Self {
            namespace,
            context,
            config,
            waitset,
            scheduler,
        } = self;
        let context = context.finish_hidden_staging_infallible();
        let config = config.finish_hidden_staging_infallible();
        let waitset = waitset.finish_hidden_staging_infallible();
        let scheduler_witness = scheduler
            .prepare_hidden_registration_witness_exact(&context, &config, &waitset)
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let scheduler = scheduler.finish_hidden_staging_infallible(scheduler_witness);
        AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1 {
            namespace,
            context,
            config,
            waitset,
            scheduler,
        }
    }
}

/// One pair member after every local runtime domain crossed Prepared -> Hidden.
///
/// The pair-wide materializer is the sole constructor. Keeping this phase in a
/// distinct move-only type prevents a member materializer from replaying the
/// hidden transition before the common selector CAS.
#[must_use = "hidden pair-member runtime custody must cross one selector or roll back exactly"]
struct AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1 {
    // Drop namespace before config can release this unpublished full PID.
    namespace: crate::namespace::UnpublishedNamespaceRootBindingCustodyV1,
    context: crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    scheduler: crate::sched::arch::AarchPidStateCohortCustodyV1,
}

impl AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1 {
    fn identity_is_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.namespace.identity() == identity
            && self.context.identity() == identity
            && self.config.identity() == identity
            && self.waitset.identity() == identity
            && self.scheduler.identity() == identity
    }

    fn runtime_domains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.identity_is_exact(identity)
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.revalidate_hidden_or_visible_exact()
            && crate::arch::aarch64::usermode::context::
                context_generation_is_locally_published_exact(identity.full_pid())
            && crate::sched::arch::pid_state_generation_is_exact(identity.full_pid())
    }

    fn hidden_or_visible_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.runtime_domains_exact(identity) && self.namespace.revalidate_hidden_or_visible_exact()
    }

    // The terminal compositor may hold the namespace table lock already.
    // Slot ownership is checked by its typed namespace seal, then vacancy by
    // finish_after_terminal; retention here never reacquires that lock.
    fn retained_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.runtime_domains_exact(identity)
            && self.namespace.visible_retained_identity_is_exact(identity)
    }

    fn enter_visible_retained_ownership_infallible(&mut self) {
        self.namespace.enter_visible_retained_ownership_infallible();
        self.scheduler.enter_visible_retained_ownership_infallible();
        self.context.enter_visible_retained_ownership_infallible();
        self.config.enter_visible_retained_ownership_infallible();
        self.waitset.enter_visible_retained_ownership_infallible();
    }
}

/// Exact pair acquisition for every non-CapTable runtime generation domain.
#[must_use = "both CapTable-free runtime claim sets must remain non-decomposable"]
struct AarchUnpublishedRuntimeGenerationPairClaimsV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    members: [Option<AarchRuntimeGenerationPairMemberCohortCustodiesV1>;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    armed: bool,
}

impl AarchUnpublishedRuntimeGenerationPairClaimsV1 {
    fn try_new_exact(identities: AarchInitialGenerationIdentityPairV1) -> Option<Self> {
        if !aarch_initial_generation_pair_identities_are_exact(identities) {
            return None;
        }
        let first_runtime =
            claim_aarch_runtime_generation_without_cap_table(identities[0].full_pid()).ok()?;
        let first = AarchRuntimeGenerationPairMemberCohortCustodiesV1::bind_exact(
            first_runtime,
            identities[0],
        )
        .ok()?;
        let second_runtime =
            match claim_aarch_runtime_generation_without_cap_table(identities[1].full_pid()) {
                Ok(runtime) => runtime,
                Err(_) => {
                    drop(first);
                    return None;
                }
            };
        let second = match AarchRuntimeGenerationPairMemberCohortCustodiesV1::bind_exact(
            second_runtime,
            identities[1],
        ) {
            Ok(second) => second,
            Err(_) => {
                drop(first);
                return None;
            }
        };
        let owner = Self {
            identities,
            members: [Some(first), Some(second)],
            armed: true,
        };
        if !owner.revalidate_exact() {
            core::mem::forget(owner);
            proc_group_exit_preclaimed_fail_stop();
        }
        Some(owner)
    }

    fn revalidate_exact(&self) -> bool {
        self.armed
            && self
                .members
                .iter()
                .zip(self.identities)
                .all(|(member, identity)| {
                    member
                        .as_ref()
                        .is_some_and(|member| member.identity_is_exact(identity))
                })
    }

    fn materialize_hidden_before_selector_cas_infallible(
        mut self,
    ) -> [AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1] {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let members = core::array::from_fn(|ordinal| {
            self.members[ordinal]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
        });
        self.armed = false;
        members.map(
            AarchRuntimeGenerationPairMemberCohortCustodiesV1::finish_hidden_staging_infallible,
        )
    }
}

impl Drop for AarchUnpublishedRuntimeGenerationPairClaimsV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for ordinal in (0..AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1).rev() {
            drop(
                self.members[ordinal]
                    .take()
                    .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            );
        }
        self.armed = false;
    }
}

struct AarchPublishedInitialGenerationRuntimeCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
    mapping_lease: Option<crate::memory::mapping_lease::PublishedUnpublishedPidAttachV1>,
    execution_user_access: Option<crate::sched::PublishedExecutionUserAccessRootRegistrationV1>,
    retirement_authority: Option<
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    >,
    retirement_permits:
        Option<crate::proc::unpublished_generation::ExecutionGenerationRetirementPermitSetV1<1>>,
    runtime: Option<AarchRuntimeGenerationCohortCustodiesV1>,
    address_identity: Option<
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    >,
    creation_admission: Option<
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    >,
    root_member_retirement: Option<crate::memory::mapping_lease::RootMemberRetirementV1>,
}

impl AarchPublishedInitialGenerationRuntimeCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn revalidate_exact(&self) -> bool {
        self.owners_exact()
            && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                self.commit_receipt.selector_identity(),
                self.commit_receipt.commit_identity(),
            ) == Some(self.commit_receipt)
    }

    /// `revalidate_exact` under the cohort gate a selector-closing exit
    /// retains.
    fn revalidate_under_gate_exact(
        &self,
        gate: &crate::proc::unpublished_generation::GenericCohortCommitGateCustodyV1,
    ) -> bool {
        self.owners_exact()
            && crate::proc::unpublished_generation::
                recover_generic_cohort_commit_receipt_under_gate_exact(
                    gate,
                    self.commit_receipt.selector_identity(),
                    self.commit_receipt.commit_identity(),
                ) == Some(self.commit_receipt)
    }

    fn owners_exact(&self) -> bool {
        self.commit_receipt.integrity_is_exact()
            && self.commit_receipt.admissions()[0].identity() == self.identity
            && self
                .mapping_lease
                .as_ref()
                .is_some_and(|owner| owner.generation_identity() == self.identity)
            && self
                .execution_user_access
                .as_ref()
                .is_some_and(|owner| owner.identity() == self.identity)
            && self
                .retirement_authority
                .as_ref()
                .is_some_and(|authority| authority.identities() == [self.identity])
            && self.retirement_permits.is_none()
            && self.root_member_retirement.is_none()
            && self.runtime.is_some()
            && self
                .address_identity
                .as_ref()
                .is_some_and(|owner| owner.generation_identity() == self.identity)
            && self
                .creation_admission
                .as_ref()
                .is_some_and(|owner| owner.identity() == self.identity)
    }

    fn selector_closed_retirement_identity_is_exact(&self) -> bool {
        self.retirement_authority.is_none()
            && self.root_member_retirement.as_ref().is_some_and(|owner| owner.retains_root(self.identity.root()))
            && self.retirement_permits.as_ref().is_some_and(|permits| {
                permits.permits_exact()[0].identity() == self.identity
            })
            && self.runtime.is_some()
            && self
                .address_identity
                .as_ref()
                .is_some_and(|owner| owner.generation_identity() == self.identity)
            && self
                .creation_admission
                .as_ref()
                .is_some_and(|owner| owner.identity() == self.identity)
            && crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(
                    self.identity.full_pid(),
                )
                .is_none()
    }

    fn finish_after_terminal_infallible(mut self) {
        if !self.selector_closed_retirement_identity_is_exact()
            || self.mapping_lease.is_some()
            || self.execution_user_access.is_some()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.runtime
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_after_terminal_infallible();
        self.address_identity
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_after_terminal_infallible();
        self.creation_admission
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_after_terminal_infallible();
        self.retirement_permits
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .retire_all_after_runtime_teardown_infallible();
    }
}

// Only an enabled single-image path can create this owner. The paired
// bootstrap still checks for absence before each publication.
#[cfg(not(any(test, kagiroi_linux_personality_active)))]
type AarchHiddenInitialGenerationRuntimeCustodyV1 = core::convert::Infallible;

#[cfg(any(test, kagiroi_linux_personality_active))]
struct AarchHiddenInitialGenerationRuntimeCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    mapping_lease: crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1,
    execution_user_access: crate::sched::PreparedExecutionUserAccessRootRegistrationV1,
    runtime: AarchRuntimeGenerationCohortCustodiesV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission:
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    visible_retained: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchHiddenInitialGenerationRuntimeCustodyV1 {
    fn identity_is_exact(&self) -> bool {
        self.mapping_lease.generation_identity() == self.identity
            && self.execution_user_access.generation_identity() == Some(self.identity)
            && self.address_identity.generation_identity() == self.identity
            && self.creation_admission.identity() == self.identity
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<1>,
    ) {
        if self.visible_retained || !self.identity_is_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        <crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1 as
            crate::proc::unpublished_generation::ExecutionGenerationVisibleRetainedOwnerV1<1>>::
            enter_visible_retained_ownership_infallible(
                &mut self.mapping_lease,
                self.identity,
                commit_identity,
            );
        self.runtime.enter_visible_retained_ownership_infallible();
        self.address_identity
            .enter_visible_retained_ownership_infallible();
        self.creation_admission
            .enter_visible_retained_ownership_infallible();
        self.visible_retained = true;
    }

    #[cfg(test)]
    fn enter_visible_retained_pair_ownership_infallible(
        &mut self,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
    ) {
        if self.visible_retained || !self.identity_is_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        <crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1 as
            crate::proc::unpublished_generation::ExecutionGenerationVisibleRetainedOwnerV1<
                AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1,
            >>::enter_visible_retained_ownership_infallible(
            &mut self.mapping_lease,
            self.identity,
            commit_identity,
        );
        self.runtime.enter_visible_retained_ownership_infallible();
        self.address_identity
            .enter_visible_retained_ownership_infallible();
        self.creation_admission
            .enter_visible_retained_ownership_infallible();
        self.visible_retained = true;
    }

    fn finish_runtime_handoff_infallible(
        self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
        retirement_authority: crate::proc::unpublished_generation::
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) -> AarchPublishedInitialGenerationRuntimeCustodyV1 {
        if !self.visible_retained
            || !self.identity_is_exact()
            || !commit_receipt.integrity_is_exact()
            || commit_receipt.admissions()[0].identity() != self.identity
            || retirement_authority.identities() != [self.identity]
        {
            core::mem::forget(retirement_authority);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let Self {
            identity,
            mapping_lease,
            execution_user_access,
            runtime,
            address_identity,
            creation_admission,
            visible_retained: _,
        } = self;
        let execution_user_access = execution_user_access.finish_runtime_handoff_infallible();
        let mapping_lease = mapping_lease.finish_runtime_handoff_infallible();
        let custody = AarchPublishedInitialGenerationRuntimeCustodyV1 {
            identity,
            commit_receipt,
            mapping_lease: Some(mapping_lease),
            execution_user_access: Some(execution_user_access),
            retirement_authority: Some(retirement_authority),
            retirement_permits: None,
            root_member_retirement: None,
            runtime: Some(runtime),
            address_identity: Some(address_identity),
            creation_admission: Some(creation_admission),
        };
        if !custody.revalidate_exact() {
            core::mem::forget(custody);
            proc_group_exit_preclaimed_fail_stop();
        }
        custody
    }
}

/// One exact AArch64 N=2 member retained by the pair runtime registry.
///
/// The common endpoint auxiliary owns the CapTable pair. This custody owns
/// every remaining member-local runtime domain plus ProcMem, MappingLease,
/// execution gate, address identity, creation admission, and address pin.
#[must_use = "hidden AArch64 pair-member custody must cross one selector or roll back exactly"]
struct AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1 {
    spawn_endpoint: AarchInitialSpawnEndpointMemberV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    mapping_lease: crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1,
    execution_user_access: crate::sched::PreparedExecutionUserAccessRootRegistrationV1,
    runtime: AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    creation_admission:
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
    visible_retained: bool,
}

/// Hidden pair-member rollback after its MappingLease owner reached terminal,
/// but before descriptor/runtime custody may reacquire lifecycle authority.
#[must_use = "post-MappingLease rollback custody must finish architecture rollback"]
struct AarchHiddenInitialGenerationPairMemberPostMappingRollbackV1 {
    spawn_endpoint: AarchInitialSpawnEndpointMemberV1,
    execution_user_access: crate::sched::PreparedExecutionUserAccessRootRegistrationV1,
    runtime: AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission:
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
}

impl AarchHiddenInitialGenerationPairMemberPostMappingRollbackV1 {
    fn rollback_architecture_after_lifecycle_release_infallible(
        self,
        page_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        let Self {
            spawn_endpoint,
            execution_user_access,
            runtime,
            address_identity,
            creation_admission,
            memory,
        } = self;
        drop(execution_user_access);
        memory.rollback_before_selector_infallible(page_tables);
        drop(spawn_endpoint);
        drop(creation_admission);
        drop(address_identity);
        drop(runtime);
    }
}

impl AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1 {
    fn identity_is_exact(&self) -> bool {
        self.spawn_endpoint.custody_is_exact(self.identity)
            && self.mapping_lease.generation_identity() == self.identity
            && self.execution_user_access.generation_identity() == Some(self.identity)
            && self.runtime.hidden_or_visible_exact(self.identity)
            && self.address_identity.generation_identity() == self.identity
            && self.address_pin.pid() == self.identity.full_pid()
            && self.address_pin.root() == self.identity.root()
            && self.address_pin.revalidate()
            && self.creation_admission.identity() == self.identity
            && self
                .creation_admission
                .retained_admitted_phase_exact(abi::proc::ENV_CREATION_PHASE_COMMITTED)
            && self.memory.identity() == self.identity
    }

    fn rollback_hidden_mapping_lease_infallible(
        self,
    ) -> AarchHiddenInitialGenerationPairMemberPostMappingRollbackV1 {
        if self.visible_retained
            || !self.identity_is_exact()
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_some()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let Self {
            spawn_endpoint,
            identity: _,
            mapping_lease,
            execution_user_access,
            runtime,
            address_identity,
            address_pin,
            creation_admission,
            memory,
            visible_retained: _,
        } = self;
        if address_pin.release_exact().is_err() {
            core::mem::forget(mapping_lease);
            core::mem::forget(execution_user_access);
            core::mem::forget(runtime);
            core::mem::forget(address_identity);
            core::mem::forget(creation_admission);
            core::mem::forget(memory);
            proc_group_exit_preclaimed_fail_stop();
        }
        mapping_lease.rollback_before_selector_infallible();
        AarchHiddenInitialGenerationPairMemberPostMappingRollbackV1 {
            spawn_endpoint,
            execution_user_access,
            runtime,
            address_identity,
            creation_admission,
            memory,
        }
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
        page_tables: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        if self.visible_retained || !self.identity_is_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        <crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1 as
            crate::proc::unpublished_generation::ExecutionGenerationVisibleRetainedOwnerV1<
                AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1,
            >>::enter_visible_retained_ownership_infallible(
            &mut self.mapping_lease,
            self.identity,
            commit_identity,
        );
        self.runtime.enter_visible_retained_ownership_infallible();
        self.address_identity
            .enter_visible_retained_ownership_infallible();
        self.creation_admission
            .enter_visible_retained_ownership_infallible();
        self.memory
            .enter_visible_retained_ownership_infallible(page_tables);
        let admission = crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_root(self.identity.full_pid(), self.identity.root())
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.spawn_endpoint.enter_visible_infallible(admission);
        self.visible_retained = true;
        if !self.identity_is_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn finish_runtime_handoff_infallible(
        self,
    ) -> AarchPublishedInitialGenerationPairMemberRuntimeCustodyV1 {
        if !self.visible_retained || !self.identity_is_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let Self {
            spawn_endpoint,
            identity,
            mapping_lease,
            execution_user_access,
            runtime,
            address_identity,
            address_pin,
            creation_admission,
            memory,
            visible_retained: _,
        } = self;
        let execution_user_access = execution_user_access.finish_runtime_handoff_infallible();
        let mapping_lease = mapping_lease.finish_runtime_handoff_infallible();
        memory.finish_runtime_handoff_infallible();
        let custody = AarchPublishedInitialGenerationPairMemberRuntimeCustodyV1 {
            spawn_endpoint,
            identity,
            mapping_lease: Some(mapping_lease),
            execution_user_access: Some(execution_user_access),
            runtime: Some(runtime),
            address_identity: Some(address_identity),
            address_pin: Some(address_pin),
            address_writer: None,
            creation_admission: Some(creation_admission),
        };
        if !custody.revalidate_exact() {
            core::mem::forget(custody);
            proc_group_exit_preclaimed_fail_stop();
        }
        custody
    }
}

struct AarchPublishedInitialGenerationPairMemberRuntimeCustodyV1 {
    spawn_endpoint: AarchInitialSpawnEndpointMemberV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    mapping_lease: Option<crate::memory::mapping_lease::PublishedUnpublishedPidAttachV1>,
    execution_user_access: Option<crate::sched::PublishedExecutionUserAccessRootRegistrationV1>,
    runtime: Option<AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1>,
    address_identity: Option<
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    >,
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    address_writer:
        Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1>,
    creation_admission: Option<
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    >,
}

impl AarchPublishedInitialGenerationPairMemberRuntimeCustodyV1 {
    fn address_authority_exact(&self) -> bool {
        match (&self.address_pin, &self.address_writer) {
            (Some(pin), None) => {
                pin.pid() == self.identity.full_pid()
                    && pin.root() == self.identity.root()
                    && pin.revalidate()
            }
            (None, Some(writer)) => {
                writer.is_release_writer_bound_exact(self.identity.full_pid(), self.identity.root())
            }
            _ => false,
        }
    }

    fn retained_except_address_authority_exact(&self) -> bool {
        self.spawn_endpoint.custody_is_exact(self.identity)
            && self
                .mapping_lease
                .as_ref()
                .is_some_and(|owner| owner.generation_identity() == self.identity)
            && self
                .execution_user_access
                .as_ref()
                .is_some_and(|owner| owner.identity() == self.identity)
            && self
                .runtime
                .as_ref()
                .is_some_and(|owner| owner.retained_exact(self.identity))
            && self
                .address_identity
                .as_ref()
                .is_some_and(|owner| owner.generation_identity() == self.identity)
            && self
                .creation_admission
                .as_ref()
                .is_some_and(|owner| owner.identity() == self.identity)
    }

    fn retained_owners_exact(&self) -> bool {
        self.retained_except_address_authority_exact() && self.address_authority_exact()
    }

    fn revalidate_exact(&self) -> bool {
        self.retained_owners_exact()
            && self.address_pin.is_some()
            && self.address_writer.is_none()
            && crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_some_and(|admission| admission.identity() == self.identity)
    }
}

struct AarchInitialGenerationRuntimePairPublicationV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
    members: [AarchPublishedInitialGenerationPairMemberRuntimeCustodyV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    retirement_authorities: Option<
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    >,
    retirement_permits:
        Option<crate::proc::unpublished_generation::ExecutionGenerationRetirementPermitSetV1<2>>,
    retirement_permits_in_flight: bool,
    address_writers_in_flight: bool,
    terminal_teardown_started: bool,
    root_member_retirements: [Option<crate::memory::mapping_lease::RootMemberRetirementV1>;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
}

impl AarchInitialGenerationRuntimePairPublicationV1 {
    fn revalidate_exact(&self) -> bool {
        self.commit_receipt.integrity_is_exact()
            && self
                .commit_receipt
                .admissions()
                .iter()
                .zip(self.identities)
                .all(|(admission, identity)| admission.identity() == identity)
            && self
                .members
                .iter()
                .zip(self.identities)
                .all(|(member, identity)| member.identity == identity && member.revalidate_exact())
            && self
                .retirement_authorities
                .as_ref()
                .is_some_and(|authorities| authorities.identities() == self.identities)
            && self.retirement_permits.is_none()
            && !self.retirement_permits_in_flight
            && !self.address_writers_in_flight
            && !self.terminal_teardown_started
            && self.root_member_retirements.iter().all(Option::is_none)
            && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                self.commit_receipt.selector_identity(),
                self.commit_receipt.commit_identity(),
            ) == Some(self.commit_receipt)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AarchInitialGenerationRuntimePairMemberV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    ordinal: u8,
}

struct AarchInitialGenerationRuntimeResidentV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    hidden_custody: Option<AarchHiddenInitialGenerationRuntimeCustodyV1>,
    hidden_pair_custody: Option<AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1>,
    publication_receipt: Option<AarchPublishedInitialGenerationRuntimeCustodyV1>,
    pair_member: Option<AarchInitialGenerationRuntimePairMemberV1>,
    pair_publication: Option<AarchInitialGenerationRuntimePairPublicationV1>,
    image_replacement_nonce: Option<u64>,
}

impl AarchInitialGenerationRuntimeResidentV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn hidden_exact(&self) -> bool {
        self.publication_receipt.is_none()
            && self.hidden_pair_custody.is_none()
            && self.pair_member.is_none()
            && self.pair_publication.is_none()
            && self.hidden_custody.as_ref().is_some_and(|custody| {
                custody.identity == self.identity
                    && !custody.visible_retained
                    && custody.identity_is_exact()
            })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn visible_retained_exact(&self) -> bool {
        self.publication_receipt.is_none()
            && self.hidden_pair_custody.is_none()
            && self.pair_member.is_none()
            && self.pair_publication.is_none()
            && self.hidden_custody.as_ref().is_some_and(|custody| {
                custody.identity == self.identity
                    && custody.visible_retained
                    && custody.identity_is_exact()
            })
    }

    fn hidden_pair_exact(
        &self,
        identities: AarchInitialGenerationIdentityPairV1,
        ordinal: usize,
    ) -> bool {
        self.publication_receipt.is_none()
            && self.hidden_custody.is_none()
            && self.pair_publication.is_none()
            && self.pair_member.is_some_and(|member| {
                member.identities == identities
                    && usize::from(member.ordinal) == ordinal
                    && identities.get(ordinal) == Some(&self.identity)
            })
            && self.hidden_pair_custody.as_ref().is_some_and(|custody| {
                custody.identity == self.identity
                    && !custody.visible_retained
                    && custody.identity_is_exact()
            })
    }

    fn visible_retained_pair_exact(
        &self,
        identities: AarchInitialGenerationIdentityPairV1,
        ordinal: usize,
    ) -> bool {
        self.publication_receipt.is_none()
            && self.hidden_custody.is_none()
            && self.pair_publication.is_none()
            && self.pair_member.is_some_and(|member| {
                member.identities == identities
                    && usize::from(member.ordinal) == ordinal
                    && identities.get(ordinal) == Some(&self.identity)
            })
            && self.hidden_pair_custody.as_ref().is_some_and(|custody| {
                custody.identity == self.identity
                    && custody.visible_retained
                    && custody.identity_is_exact()
            })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn publication_receipt_exact(&self) -> bool {
        self.single_publication_shape_exact()
            && self
                .publication_receipt
                .as_ref()
                .is_some_and(AarchPublishedInitialGenerationRuntimeCustodyV1::revalidate_exact)
    }

    fn publication_receipt_under_gate_exact(
        &self,
        gate: &crate::proc::unpublished_generation::GenericCohortCommitGateCustodyV1,
    ) -> bool {
        self.single_publication_shape_exact()
            && self
                .publication_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.revalidate_under_gate_exact(gate))
    }

    fn single_publication_shape_exact(&self) -> bool {
        self.image_replacement_nonce.is_none()
            && self.hidden_custody.is_none()
            && self.hidden_pair_custody.is_none()
            && self.pair_member.is_none()
            && self.pair_publication.is_none()
    }
}

enum AarchInitialGenerationRuntimeCustodySlotV1 {
    Reserved {
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    },
    Resident(AarchInitialGenerationRuntimeResidentV1),
    RetirementReserved(AarchPublishedInitialGenerationRuntimeCustodyV1),
}

const AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_CAPACITY_V1: usize = MAX_ENVS * 2;
static AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1: Mutex<
    Vec<AarchInitialGenerationRuntimeCustodySlotV1>,
> = Mutex::new(Vec::new());

#[cfg(any(test, kagiroi_linux_personality_active))]
#[must_use = "runtime custody reservation must become a stable resident before selector CAS"]
struct AarchInitialGenerationRuntimeCustodyReservationV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchInitialGenerationRuntimeCustodyReservationV1 {
    fn prepare_exact(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<Self> {
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        if slots.len() >= AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_CAPACITY_V1
            || slots.iter().any(|slot| match slot {
                AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity: resident } => {
                    resident.full_pid() == identity.full_pid()
                }
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) => {
                    resident.identity.full_pid() == identity.full_pid()
                }
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody) => {
                    custody.identity.full_pid() == identity.full_pid()
                }
            })
        {
            return None;
        }
        slots.try_reserve_exact(1).ok()?;
        let slot_index = slots.len();
        slots.push(AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity });
        Some(Self {
            identity,
            slots: Some(slots),
            slot_index,
            armed: true,
        })
    }

    fn materialize_hidden_before_selector_cas_infallible(
        mut self,
        custody: AarchHiddenInitialGenerationRuntimeCustodyV1,
    ) -> AarchHiddenInitialGenerationRuntimeCustodyHandoffV1 {
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if !self.armed
            || custody.identity != self.identity
            || !custody.identity_is_exact()
            || slots.get(self.slot_index).is_none_or(|slot| {
                !matches!(
                    slot,
                    AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity }
                        if *identity == self.identity
                )
            })
        {
            core::mem::forget(custody);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        slots[self.slot_index] = AarchInitialGenerationRuntimeCustodySlotV1::Resident(
            AarchInitialGenerationRuntimeResidentV1 {
                identity: self.identity,
                hidden_custody: Some(custody),
                hidden_pair_custody: None,
                publication_receipt: None,
                pair_member: None,
                pair_publication: None,
                image_replacement_nonce: None,
            },
        );
        self.armed = false;
        AarchHiddenInitialGenerationRuntimeCustodyHandoffV1 {
            identity: self.identity,
            slots: Some(slots),
            slot_index: self.slot_index,
            armed: true,
        }
    }

    fn rollback_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let Some(slots) = self.slots.as_mut() else {
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        };
        if slots.get(self.slot_index).is_none_or(|slot| {
            !matches!(
                slot,
                AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity }
                    if *identity == self.identity
            )
        }) {
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        slots.remove(self.slot_index);
        self.armed = false;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchInitialGenerationRuntimeCustodyReservationV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

fn aarch_initial_generation_runtime_pair_can_reserve_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
) -> bool {
    aarch_initial_generation_pair_identities_are_exact(identities)
        && slots
            .len()
            .checked_add(AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1)
            .is_some_and(|len| len <= AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_CAPACITY_V1)
        && slots.iter().all(|slot| {
            let resident_pid = match slot {
                AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity } => {
                    identity.full_pid()
                }
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) => {
                    resident.identity.full_pid()
                }
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody) => {
                    custody.identity.full_pid()
                }
            };
            identities
                .iter()
                .all(|identity| identity.full_pid() != resident_pid)
        })
}

fn aarch_initial_generation_runtime_pair_reserved_slots_are_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
    slot_indices: AarchInitialGenerationSlotIndexPairV1,
) -> bool {
    aarch_initial_generation_pair_identities_are_exact(identities)
        && slot_indices[0]
            .checked_add(1)
            .is_some_and(|next| next == slot_indices[1])
        && slot_indices
            .into_iter()
            .zip(identities)
            .all(|(slot_index, expected)| {
                matches!(
                    slots.get(slot_index),
                    Some(AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity })
                        if *identity == expected
                )
            })
}

fn aarch_initial_generation_runtime_pair_residents_are_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
    slot_indices: AarchInitialGenerationSlotIndexPairV1,
    visible_retained: bool,
) -> bool {
    aarch_initial_generation_pair_identities_are_exact(identities)
        && slot_indices[0]
            .checked_add(1)
            .is_some_and(|next| next == slot_indices[1])
        && slot_indices.into_iter().zip(identities).enumerate().all(
            |(ordinal, (slot_index, expected))| {
                let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
                    slots.get(slot_index)
                else {
                    return false;
                };
                resident.identity == expected
                    && if visible_retained {
                        resident.visible_retained_pair_exact(identities, ordinal)
                    } else {
                        resident.hidden_pair_exact(identities, ordinal)
                    }
            },
        )
}

fn aarch_initial_generation_runtime_pair_publication_is_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
    slot_indices: AarchInitialGenerationSlotIndexPairV1,
) -> bool {
    if !aarch_initial_generation_pair_identities_are_exact(identities)
        || slot_indices[0]
            .checked_add(1)
            .is_none_or(|next| next != slot_indices[1])
    {
        return false;
    }
    let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(head)) =
        slots.get(slot_indices[0])
    else {
        return false;
    };
    let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(follower)) =
        slots.get(slot_indices[1])
    else {
        return false;
    };
    let member_is_exact = |resident: &AarchInitialGenerationRuntimeResidentV1, ordinal: usize| {
        resident.identity == identities[ordinal]
            && resident.hidden_custody.is_none()
            && resident.hidden_pair_custody.is_none()
            && resident.publication_receipt.is_none()
            && resident.pair_member.is_some_and(|member| {
                member.identities == identities && usize::from(member.ordinal) == ordinal
            })
    };
    member_is_exact(head, 0)
        && member_is_exact(follower, 1)
        && head.pair_publication.as_ref().is_some_and(|publication| {
            publication.identities == identities && publication.revalidate_exact()
        })
        && follower.pair_publication.is_none()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchInitialGenerationRuntimeCustodyPairPhaseV1 {
    Reserved,
    Hidden,
    VisibleRetained,
    Terminal,
}

/// Exact two-participant runtime-registry owner under one writer guard.
#[must_use = "both runtime reservations must become stable residents or roll back together"]
struct AarchInitialGenerationRuntimeCustodyPairReservationV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    slot_indices: AarchInitialGenerationSlotIndexPairV1,
    phase: AarchInitialGenerationRuntimeCustodyPairPhaseV1,
}

impl AarchInitialGenerationRuntimeCustodyPairReservationV1 {
    fn prepare_pair_exact(identities: AarchInitialGenerationIdentityPairV1) -> Option<Self> {
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        if !aarch_initial_generation_runtime_pair_can_reserve_exact(&slots, identities) {
            return None;
        }
        slots
            .try_reserve_exact(AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1)
            .ok()?;
        let first_slot = slots.len();
        let second_slot = first_slot.checked_add(1)?;
        for identity in identities {
            slots.push(AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity });
        }
        let slot_indices = [first_slot, second_slot];
        if !aarch_initial_generation_runtime_pair_reserved_slots_are_exact(
            &slots,
            identities,
            slot_indices,
        ) {
            core::mem::forget(slots);
            proc_group_exit_preclaimed_fail_stop();
        }
        Some(Self {
            identities,
            slots: Some(slots),
            slot_indices,
            phase: AarchInitialGenerationRuntimeCustodyPairPhaseV1::Reserved,
        })
    }

    fn reserved_exact(&self) -> bool {
        self.phase == AarchInitialGenerationRuntimeCustodyPairPhaseV1::Reserved
            && self.slots.as_ref().is_some_and(|slots| {
                aarch_initial_generation_runtime_pair_reserved_slots_are_exact(
                    slots,
                    self.identities,
                    self.slot_indices,
                )
            })
    }

    fn residents_exact(&self, visible_retained: bool) -> bool {
        self.slots.as_ref().is_some_and(|slots| {
            aarch_initial_generation_runtime_pair_residents_are_exact(
                slots,
                self.identities,
                self.slot_indices,
                visible_retained,
            )
        })
    }

    fn hidden_exact(&self) -> bool {
        self.phase == AarchInitialGenerationRuntimeCustodyPairPhaseV1::Hidden
            && self.residents_exact(false)
    }

    fn with_hidden_mapping_lease_pair_read_witness_infallible(
        &self,
        lifecycle: &crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
        apply: impl for<'witness> FnOnce(
            crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'witness>,
        ),
    ) {
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        let slots = self
            .slots
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let first = match slots.get(self.slot_indices[0]) {
            Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) => resident,
            _ => proc_group_exit_preclaimed_fail_stop(),
        };
        let second = match slots.get(self.slot_indices[1]) {
            Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) => resident,
            _ => proc_group_exit_preclaimed_fail_stop(),
        };
        let first_mapping = &first
            .hidden_pair_custody
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .mapping_lease;
        let second_mapping = &second
            .hidden_pair_custody
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .mapping_lease;
        let witness =
            crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1::mint_exact(
                lifecycle,
                [first_mapping, second_mapping],
                self.identities,
            )
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        apply(witness);
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn materialize_hidden_pair_before_selector_cas_infallible(
        &mut self,
        custodies: AarchHiddenInitialGenerationRuntimeCustodyPairV1,
    ) {
        if !self.reserved_exact()
            || !custodies
                .iter()
                .zip(self.identities)
                .all(|(custody, identity)| {
                    custody.identity == identity && custody.identity_is_exact()
                })
        {
            core::mem::forget(custodies);
            proc_group_exit_preclaimed_fail_stop();
        }
        let slots = self
            .slots
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        for (ordinal, ((slot_index, identity), custody)) in self
            .slot_indices
            .into_iter()
            .zip(self.identities)
            .zip(custodies)
            .enumerate()
        {
            slots[slot_index] = AarchInitialGenerationRuntimeCustodySlotV1::Resident(
                AarchInitialGenerationRuntimeResidentV1 {
                    identity,
                    hidden_custody: None,
                    hidden_pair_custody: Some(custody),
                    publication_receipt: None,
                    pair_member: Some(AarchInitialGenerationRuntimePairMemberV1 {
                        identities: self.identities,
                        ordinal: u8::try_from(ordinal)
                            .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop()),
                    }),
                    pair_publication: None,
                    image_replacement_nonce: None,
                },
            );
        }
        self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::Hidden;
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn rollback_before_selector_infallible(
        mut self,
    ) -> Option<AarchHiddenInitialGenerationRuntimeCustodyPairV1> {
        if matches!(
            self.phase,
            AarchInitialGenerationRuntimeCustodyPairPhaseV1::VisibleRetained
                | AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal
        ) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let hidden = self.phase == AarchInitialGenerationRuntimeCustodyPairPhaseV1::Hidden;
        if (hidden && !self.hidden_exact()) || (!hidden && !self.reserved_exact()) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let second = slots.remove(self.slot_indices[1]);
        let first = slots.remove(self.slot_indices[0]);
        self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal;
        if !hidden {
            return None;
        }
        let (mut first, mut second) = match (first, second) {
            (
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(first),
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(second),
            ) => (first, second),
            (first, second) => {
                core::mem::forget(first);
                core::mem::forget(second);
                core::mem::forget(slots);
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop();
            }
        };
        let custodies = [
            first
                .hidden_pair_custody
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            second
                .hidden_pair_custody
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
        ];
        drop(slots);
        Some(custodies)
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
        page_tables: [&crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    ) {
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        let slots = self
            .slots
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        for (ordinal, slot_index) in self.slot_indices.into_iter().enumerate() {
            let AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) =
                &mut slots[slot_index]
            else {
                proc_group_exit_preclaimed_fail_stop();
            };
            resident
                .hidden_pair_custody
                .as_mut()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .enter_visible_retained_ownership_infallible(commit_identity, page_tables[ordinal]);
        }
        self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::VisibleRetained;
        if !self.residents_exact(true) {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn finish_runtime_handoff_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
        retirement_authorities: crate::proc::unpublished_generation::
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    ) {
        let recovered =
            crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                commit_receipt.selector_identity(),
                commit_receipt.commit_identity(),
            );
        if self.phase != AarchInitialGenerationRuntimeCustodyPairPhaseV1::VisibleRetained
            || !self.residents_exact(true)
            || !commit_receipt.integrity_is_exact()
            || commit_receipt
                .admissions()
                .iter()
                .zip(self.identities)
                .any(|(admission, identity)| admission.identity() != identity)
            || recovered != Some(commit_receipt)
            || retirement_authorities.identities() != self.identities
        {
            core::mem::forget(retirement_authorities);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let first = match slots.get_mut(self.slot_indices[0]) {
            Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) => resident
                .hidden_pair_custody
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            _ => {
                core::mem::forget(retirement_authorities);
                core::mem::forget(slots);
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
        let second = match slots.get_mut(self.slot_indices[1]) {
            Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) => resident
                .hidden_pair_custody
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            _ => {
                core::mem::forget(first);
                core::mem::forget(retirement_authorities);
                core::mem::forget(slots);
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
        let publication = AarchInitialGenerationRuntimePairPublicationV1 {
            identities: self.identities,
            commit_receipt,
            members: [
                first.finish_runtime_handoff_infallible(),
                second.finish_runtime_handoff_infallible(),
            ],
            retirement_authorities: Some(retirement_authorities),
            retirement_permits: None,
            retirement_permits_in_flight: false,
            address_writers_in_flight: false,
            terminal_teardown_started: false,
            root_member_retirements: core::array::from_fn(|_| None),
        };
        if !publication.revalidate_exact() {
            core::mem::forget(publication);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(head)) =
            slots.get_mut(self.slot_indices[0])
        else {
            core::mem::forget(publication);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        };
        if head.pair_publication.replace(publication).is_some() {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        if !aarch_initial_generation_runtime_pair_publication_is_exact(
            &slots,
            self.identities,
            self.slot_indices,
        ) {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(slots);
        self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal;
    }

    fn rollback_reserved_in_place(&mut self) {
        if self.phase != AarchInitialGenerationRuntimeCustodyPairPhaseV1::Reserved {
            return;
        }
        if !self.reserved_exact() {
            self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal;
            proc_group_exit_preclaimed_fail_stop();
        }
        let slots = self
            .slots
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        for slot_index in self.slot_indices.into_iter().rev() {
            slots.remove(slot_index);
        }
        self.phase = AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal;
    }
}

impl Drop for AarchInitialGenerationRuntimeCustodyPairReservationV1 {
    fn drop(&mut self) {
        self.rollback_reserved_in_place();
        if self.phase != AarchInitialGenerationRuntimeCustodyPairPhaseV1::Terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

fn aarch_initial_generation_runtime_pair_slot_indices_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
) -> Option<AarchInitialGenerationSlotIndexPairV1> {
    if !aarch_initial_generation_pair_identities_are_exact(identities) {
        return None;
    }
    let mut found = None;
    for first_index in 0..slots.len().saturating_sub(1) {
        let second_index = first_index + 1;
        let (
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(first),
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(second),
        ) = (&slots[first_index], &slots[second_index])
        else {
            continue;
        };
        let first_exact = first.identity == identities[0]
            && first.hidden_custody.is_none()
            && first.hidden_pair_custody.is_none()
            && first.publication_receipt.is_none()
            && first
                .pair_member
                .is_some_and(|member| member.identities == identities && member.ordinal == 0)
            && first
                .pair_publication
                .as_ref()
                .is_some_and(|publication| publication.identities == identities);
        let second_exact = second.identity == identities[1]
            && second.hidden_custody.is_none()
            && second.hidden_pair_custody.is_none()
            && second.publication_receipt.is_none()
            && second
                .pair_member
                .is_some_and(|member| member.identities == identities && member.ordinal == 1)
            && second.pair_publication.is_none();
        if first_exact && second_exact {
            if found.replace([first_index, second_index]).is_some() {
                return None;
            }
        }
    }
    found
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[must_use = "stable hidden runtime custody must cross selector CAS or roll back exactly"]
struct AarchHiddenInitialGenerationRuntimeCustodyHandoffV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchHiddenInitialGenerationRuntimeCustodyHandoffV1 {
    fn rollback_hidden_infallible(mut self) -> AarchHiddenInitialGenerationRuntimeCustodyV1 {
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let slot = slots.remove(self.slot_index);
        let AarchInitialGenerationRuntimeCustodySlotV1::Resident(mut resident) = slot else {
            core::mem::forget(slot);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.identity != self.identity || !resident.hidden_exact() {
            core::mem::forget(resident);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let custody = resident
            .hidden_custody
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        drop(slots);
        self.armed = false;
        custody
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<1>,
    ) -> AarchVisibleInitialGenerationRuntimeCustodyHandoffV1 {
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            slots.get_mut(self.slot_index)
        else {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.identity != self.identity || !resident.hidden_exact() {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        resident
            .hidden_custody
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .enter_visible_retained_ownership_infallible(commit_identity);
        if !resident.visible_retained_exact() {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.armed = false;
        AarchVisibleInitialGenerationRuntimeCustodyHandoffV1 {
            identity: self.identity,
            slots: Some(slots),
            slot_index: self.slot_index,
            armed: true,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchHiddenInitialGenerationRuntimeCustodyHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[must_use = "visible runtime handoff must materialize one exact receipt in its stable resident"]
struct AarchVisibleInitialGenerationRuntimeCustodyHandoffV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchVisibleInitialGenerationRuntimeCustodyHandoffV1 {
    fn finish_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
        retirement_authority: crate::proc::unpublished_generation::
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) {
        let recovered =
            crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                commit_receipt.selector_identity(),
                commit_receipt.commit_identity(),
            );
        if !self.armed
            || !commit_receipt.integrity_is_exact()
            || commit_receipt.admissions()[0].identity() != self.identity
            || recovered != Some(commit_receipt)
            || retirement_authority.identities() != [self.identity]
        {
            core::mem::forget(retirement_authority);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let Some(AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)) =
            slots.get_mut(self.slot_index)
        else {
            core::mem::forget(retirement_authority);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.identity != self.identity || !resident.visible_retained_exact() {
            core::mem::forget(retirement_authority);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let hidden = resident
            .hidden_custody
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let receipt =
            hidden.finish_runtime_handoff_infallible(commit_receipt, retirement_authority);
        if !receipt.revalidate_exact() || resident.publication_receipt.is_some() {
            core::mem::forget(receipt);
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        resident.publication_receipt = Some(receipt);
        if !resident.publication_receipt_exact() {
            core::mem::forget(slots);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(slots);
        self.armed = false;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchVisibleInitialGenerationRuntimeCustodyHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Exact retirement handle for the stable AArch64 runtime resident.
///
/// The first successful preparation closes the common selector with the
/// MappingLease identity pin and stores the complete permit set in the same
/// bounded registry cell. Dropping the lightweight handle never reopens the
/// selector or loses the retained custody; a retry can only resume the same
/// exact terminal suffix.
///
/// The handle owns the runtime custody slots guard the exit took before its
/// context/capability terminal guards, from the selector closure until the
/// terminal take. Every later slot access borrows it; nothing behind
/// CAP_TABLES / USER_CONTEXTS re-locks the slots.
#[must_use = "selector-closed runtime custody must finish exact terminal teardown"]
struct AarchInitialGenerationRuntimeRetirementV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>>,
    armed: bool,
}

impl AarchInitialGenerationRuntimeRetirementV1 {
    /// Closes the selector under the exit's retained slots, cohort gate and
    /// registry. The closure identity pin revalidates the attach under the
    /// retained registry immediately before the selector CAS.
    fn prepare_exact(
        locks: AarchInitialGenerationExitLocksV1,
        full_pid: u32,
        root: u64,
    ) -> Result<Option<Self>, ()> {
        let AarchInitialGenerationExitLocksV1 {
            registry,
            gate,
            mut slots,
        } = locks;
        let mut resident_index = None;
        let mut retained_index = None;
        for (index, slot) in slots.iter().enumerate() {
            match slot {
                AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident)
                    if resident.identity.full_pid() == full_pid =>
                {
                    if resident.identity.root() != root
                        || !resident.publication_receipt_under_gate_exact(&gate)
                        || resident_index.replace(index).is_some()
                        || retained_index.is_some()
                    {
                        return Err(());
                    }
                }
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody)
                    if custody.identity.full_pid() == full_pid =>
                {
                    if custody.identity.root() != root
                        || !custody.selector_closed_retirement_identity_is_exact()
                        || retained_index.replace(index).is_some()
                        || resident_index.is_some()
                    {
                        return Err(());
                    }
                }
                AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity }
                    if identity.full_pid() == full_pid =>
                {
                    return Err(());
                }
                _ => {}
            }
        }
        if let Some(index) = retained_index {
            let AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody) =
                &slots[index]
            else {
                proc_group_exit_preclaimed_fail_stop();
            };
            let identity = custody.identity;
            drop(registry);
            drop(gate);
            return Ok(Some(Self {
                identity,
                slots: Some(slots),
                armed: true,
            }));
        }
        let Some(index) = resident_index else {
            return if crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(full_pid)
                .is_some()
            {
                Err(())
            } else {
                Ok(None)
            };
        };
        // The retained publication cell, rather than this lightweight handle,
        // keeps the exact root exclusion after the selector is closed.
        let root_member_retirement = registry
            .prepare_root_member_retirement(full_pid, root)
            .map_err(|_| ())?;
        let slot = slots.remove(index);
        let AarchInitialGenerationRuntimeCustodySlotV1::Resident(mut resident) = slot else {
            core::mem::forget(slot);
            proc_group_exit_preclaimed_fail_stop();
        };
        if resident.hidden_custody.is_some()
            || !resident.publication_receipt_under_gate_exact(&gate)
        {
            core::mem::forget(resident);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut custody = resident
            .publication_receipt
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let authority = custody
            .retirement_authority
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let closed = {
            let pin = custody
                .mapping_lease
                .as_ref()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .retirement_pin_under(&registry);
            crate::proc::unpublished_generation::
                take_execution_generation_retirement_permit_set_under_gate_exact(
                    &gate,
                    [&pin],
                    authority,
                )
        };
        drop(registry);
        drop(gate);
        let permit_set = match closed {
            Ok(permit_set) => permit_set,
            Err(authority) => {
                custody.retirement_authority = Some(authority);
                resident.publication_receipt = Some(custody);
                slots.insert(
                    index,
                    AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident),
                );
                return Err(());
            }
        };
        custody.retirement_permits = Some(permit_set);
        custody.root_member_retirement = Some(root_member_retirement);
        let identity = custody.identity;
        if !custody.selector_closed_retirement_identity_is_exact() {
            core::mem::forget(custody);
            proc_group_exit_preclaimed_fail_stop();
        }
        slots.insert(
            index,
            AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody),
        );
        Ok(Some(Self {
            identity,
            slots: Some(slots),
            armed: true,
        }))
    }

    const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    /// The handle is constructed only after the common selector is closed and
    /// the complete permit set is retained in `RetirementReserved`. This
    /// non-locking predicate is the only variant permitted while `PROC_TABLE`
    /// is already locked; revalidating the runtime registry there would invert
    /// the publication/retirement lock order.
    const fn retains_selector_closed_identity_exact(&self) -> bool {
        self.armed
    }

    fn selector_closed_exact(&self) -> bool {
        if !self.retains_selector_closed_identity_exact() {
            return false;
        }
        let Some(slots) = self.slots.as_ref() else {
            return false;
        };
        let mut found = false;
        for slot in slots.iter() {
            if matches!(
                slot,
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody)
                    if custody.identity == self.identity
                        && custody.selector_closed_retirement_identity_is_exact()
            ) {
                if found {
                    proc_group_exit_preclaimed_fail_stop();
                }
                found = true;
            }
        }
        found
    }

    fn begin_mapping_teardown_exact<'a>(
        &mut self,
        lifecycle: &'a crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
        reason: u32,
        retire_root: bool,
    ) -> Result<crate::memory::mapping_lease::AddressSpaceTeardownGuard<'a>, ()> {
        if !self.selector_closed_exact() {
            return Err(());
        }
        let identity = self.identity;
        let slots = self.slots.as_mut().ok_or(())?;
        let Some(custody) = slots.iter_mut().find_map(|slot| match slot {
            AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody)
                if custody.identity == identity =>
            {
                Some(custody)
            }
            _ => None,
        }) else {
            return Err(());
        };
        let mapping = custody.mapping_lease.take().ok_or(())?;
        let permit = &custody
            .retirement_permits
            .as_ref()
            .ok_or(())?
            .permits_exact()[0];
        match mapping.begin_selector_closed_teardown_exact(lifecycle, permit, reason, retire_root) {
            Ok(teardown) => Ok(teardown),
            Err((_error, mapping)) => {
                custody.mapping_lease = Some(mapping);
                Err(())
            }
        }
    }

    fn finish_execution_user_access_teardown_infallible(
        &mut self,
        mut exclusive: crate::sched::PreparedExecutionUserAccessExclusiveV1,
    ) {
        if !self.selector_closed_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        let identity = self.identity;
        let custody = self
            .slots
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .iter_mut()
            .find_map(|slot| match slot {
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody)
                    if custody.identity == identity =>
                {
                    Some(custody)
                }
                _ => None,
            })
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let owner = custody
            .execution_user_access
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let permit = &custody
            .retirement_permits
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .permits_exact()[0];
        if let Err((evidence, owner)) =
            owner.begin_selector_closed_teardown_exact(permit, Some(&mut exclusive))
        {
            custody.execution_user_access = Some(owner);
            evidence.stop(abi::stop_record::StopClass::Invariant);
        }
    }

    fn take_after_terminal_infallible(mut self) -> AarchPublishedInitialGenerationRuntimeCustodyV1 {
        if !self.selector_closed_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let mut found = None;
        for (index, slot) in slots.iter().enumerate() {
            if matches!(
                slot,
                AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody)
                    if custody.identity == self.identity
            ) && found.replace(index).is_some()
            {
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop();
            }
        }
        let index = match found {
            Some(index) => index,
            None => {
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
        let slot = slots.remove(index);
        let AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody) = slot else {
            core::mem::forget(slot);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        };
        if custody.identity != self.identity
            || custody.mapping_lease.is_some()
            || custody.execution_user_access.is_some()
            || !custody.selector_closed_retirement_identity_is_exact()
        {
            core::mem::forget(custody);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.armed = false;
        custody
    }
}

/// Global exclusions an exit takes after its root writer is exclusive and
/// before its context/capability terminal guards, in the order lifecycle ->
/// runtime custody slots -> cohort gate -> MappingLease registry. A PID with
/// no runtime custody slot under the slots guard (the Proc release
/// reservation excludes a new publication of it) is a normal exit and keeps
/// only the lifecycle guard.
#[must_use = "exit lock custody must cover the context/capability terminal arms"]
struct AarchPidExitLockCustodyV1 {
    // Fields drop in declaration order: initial-generation locks first.
    initial: Option<AarchInitialGenerationExitLocksV1>,
    lifecycle: crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
}

struct AarchInitialGenerationExitLocksV1 {
    registry: crate::memory::mapping_lease::MappingLeaseRetirementRegistryCustodyV1,
    gate: crate::proc::unpublished_generation::GenericCohortCommitGateCustodyV1,
    slots: MutexGuard<'static, Vec<AarchInitialGenerationRuntimeCustodySlotV1>>,
}

impl AarchPidExitLockCustodyV1 {
    fn acquire(pid: u32) -> Self {
        let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
        let slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        let runtime_custody = slots.iter().any(|slot| match slot {
            AarchInitialGenerationRuntimeCustodySlotV1::Reserved { identity } => {
                identity.full_pid() == pid
            }
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(resident) => {
                resident.identity.full_pid() == pid
            }
            AarchInitialGenerationRuntimeCustodySlotV1::RetirementReserved(custody) => {
                custody.identity.full_pid() == pid
            }
        });
        if !runtime_custody {
            drop(slots);
            return Self {
                initial: None,
                lifecycle,
            };
        }
        let gate =
            crate::proc::unpublished_generation::acquire_generic_cohort_commit_gate_custody();
        let registry =
            crate::memory::mapping_lease::MappingLeaseRetirementRegistryCustodyV1::acquire(
                &lifecycle,
            );
        Self {
            initial: Some(AarchInitialGenerationExitLocksV1 {
                registry,
                gate,
                slots,
            }),
            lifecycle,
        }
    }

    /// A normal exit keeps the existing refusal of a published generation
    /// that has no runtime custody.
    fn prepare_initial_generation_retirement(
        &mut self,
        pid: u32,
        root: u64,
    ) -> Result<Option<AarchInitialGenerationRuntimeRetirementV1>, ()> {
        match self.initial.take() {
            Some(locks) => AarchInitialGenerationRuntimeRetirementV1::prepare_exact(locks, pid, root),
            None if crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(pid)
                .is_some() =>
            {
                Err(())
            }
            None => Ok(None),
        }
    }

    fn into_lifecycle(self) -> crate::memory::mapping_lease::AddressSpaceLifecycleGuard {
        let Self { initial, lifecycle } = self;
        drop(initial);
        lifecycle
    }
}

impl Drop for AarchInitialGenerationRuntimeRetirementV1 {
    fn drop(&mut self) {
        // Selector closure is irreversible. The complete permit/custody set
        // remains in the bounded RetirementReserved cell for fail-closed
        // diagnosis or an exact retry.
        self.armed = false;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn claim_pid_runtime_generation_domains_owned(
    pid: u32,
) -> Result<
    (
        AarchUnpublishedRuntimeClaimsOwnerV1,
        AarchUnpublishedCapTableClaimOwnerV1,
    ),
    ProcError,
> {
    if !crate::arch::aarch64::usermode::context::claim_context_generation(pid) {
        return Err(ProcError::Busy);
    }
    if !crate::sched::arch::claim_pid_state_generation(pid) {
        if !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(pid) {
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::Busy);
    }
    if crate::sched::waitset::claim_pid(pid)
        != crate::sched::waitset::WaitsetClaimOutcomeV1::Claimed
    {
        if !crate::sched::arch::rollback_pid_state_generation_claim(pid)
            || !crate::arch::aarch64::usermode::context::rollback_context_generation_claim(pid)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::Busy);
    }
    let runtime = AarchUnpublishedRuntimeClaimsOwnerV1 { pid, active: true };
    if !crate::cap::table::claim_generation(pid) {
        drop(runtime);
        return Err(ProcError::Busy);
    }
    Ok((
        runtime,
        AarchUnpublishedCapTableClaimOwnerV1 { pid, active: true },
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PidRuntimeReleaseFailurePostureV1 {
    ReversibleRollback,
    RetainExactAuthoritiesAndFailStop,
}

impl PidRuntimeReleaseFailurePostureV1 {
    const fn must_retain_exact_authorities(self) -> bool {
        matches!(self, Self::RetainExactAuthoritiesAndFailStop)
    }
}

fn close_preclaimed_release_preflight_failure(
    failure_posture: PidRuntimeReleaseFailurePostureV1,
    address_identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
    execution_user_access_exclusive: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
) {
    if failure_posture.must_retain_exact_authorities() {
        core::mem::forget(address_identity);
        if let Some(exclusive) = execution_user_access_exclusive {
            exclusive.quarantine_and_fail_stop();
        }
        proc_group_exit_preclaimed_fail_stop();
    }
    drop(address_identity);
    if let Some(exclusive) = execution_user_access_exclusive {
        exclusive.release_infallible();
    }
}

/// Preparation owner for the preclaimed ProcTable release slot.
///
/// Fresh published-address abort is terminal: once its sole exact reader pin
/// becomes the exclusive address writer, neither authority may reopen on a
/// later seal-preparation failure. Ordinary release remains reversible.
struct PidRuntimeProcTableReleasePreparationV1 {
    reservation: Option<ProcTableReleaseReservationV1<'static>>,
    failure_posture: PidRuntimeReleaseFailurePostureV1,
}

impl PidRuntimeProcTableReleasePreparationV1 {
    fn new(
        reservation: ProcTableReleaseReservationV1<'static>,
        failure_posture: PidRuntimeReleaseFailurePostureV1,
    ) -> Self {
        Self {
            reservation: Some(reservation),
            failure_posture,
        }
    }

    fn abort(mut self) {
        let reservation = self
            .reservation
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if self.failure_posture.must_retain_exact_authorities() {
            core::mem::forget(reservation);
            proc_group_exit_preclaimed_fail_stop();
        }
        reservation.abort();
    }

    fn into_retirement(mut self) -> ProcTableReleaseReservationV1<'static> {
        self.reservation
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
    }
}

impl Drop for PidRuntimeProcTableReleasePreparationV1 {
    fn drop(&mut self) {
        let Some(reservation) = self.reservation.take() else {
            return;
        };
        if self.failure_posture.must_retain_exact_authorities() {
            core::mem::forget(reservation);
            proc_group_exit_preclaimed_fail_stop();
        }
        reservation.abort();
    }
}

struct PidRuntimeGenerationRetirementV1 {
    finished: bool,
    pid: u32,
    root: u64,
    failure_posture: PidRuntimeReleaseFailurePostureV1,
    root_member_retirement: Option<crate::memory::mapping_lease::RootMemberRetirementV1>,
    closed_image_memory: Option<crate::memory::proc_mem::PreparedClosedImageMemoryRetirementV1>,
    detached_image_memory: Option<crate::arch::aarch64::paging::DetachedClosedImageReclaimV1>,
    closed_image_mapping_completion:
        Option<crate::memory::mapping_lease::AddressSpaceRetirementCompletedV1>,
    initial_generation: Option<AarchInitialGenerationRuntimeRetirementV1>,
    initial_export:
        Option<crate::protected_endpoint::initial_export::InitialImageExportRuntimeRetirementV1>,
    initial_export_terminal: bool,
    execution_user_access_exclusive: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
    execution_user_access_unregister_incarnation: Option<u64>,
    execution_creation_admission: Option<
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionRetirementV1,
    >,
    execution_lifecycle_exit:
        Option<crate::sched::execution_lifecycle::ExecutionLifecyclePidExitInvalidationOwnerV1>,
    initial_image_creator_exit:
        Option<crate::proc::initial_image::InitialImageCreatorExitInvalidationOwnerV1>,
    lifecycle_preoffer_committed: bool,
    /// Owed once the lifecycle cohort published; delivered by the release
    /// origin after the lifecycle guard and every teardown owner are gone.
    creator_notification: Option<
        crate::sched::execution_lifecycle_syscall::PublishedLifecycleCreatorEventNotificationV1,
    >,
    address_identity:
        Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1>,
    scheduler: Option<crate::sched::arch::SchedGroupTerminalSealV1<1>>,
    hint: Option<crate::sched::hint::ProductionHintRetirementSealV1>,
    irq: Option<crate::arch::aarch64::irq::IrqOwnerGroupTeardownSealV1<1>>,
    proc_table_release: Option<ProcTableReleaseReservationV1<'static>>,
    res_table: Option<
        crate::cap::res_table::ResGroupExitReservation<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    >,
    waitset: Option<crate::sched::waitset::WaitsetGroupTerminalCommitArmedV1<1>>,
    reservation: Option<crate::sched::reservation::SchedReservationGroupExitTerminalArmedV1<1>>,
    event_tx: Option<crate::event::tx::EventTxGroupTerminalSealV1<1>>,
    lease: Option<crate::cap::lease::LeaseGroupTerminalSealV1<1>>,
    namespace: Option<crate::namespace::NamespaceGroupTerminalCommitArmedV1<1>>,
    log: Option<crate::log::arch::LogGroupTerminalCommitArmedV1<1>>,
    pgfault: Option<crate::proc::pgfault::PgfaultGroupTerminalCommitArmedV1<1>>,
    context: Option<crate::arch::aarch64::usermode::context::ContextGroupTerminalCommitArmedV1<1>>,
    cap_table: Option<crate::cap::table::CapTableGenerationTerminalArmedV1<1>>,
}

impl PidRuntimeGenerationRetirementV1 {
    const fn must_fail_closed_on_release_error(&self) -> bool {
        self.failure_posture.must_retain_exact_authorities()
    }

    fn fail_stop_preserving_preclaimed_release(mut self) -> ! {
        let execution_user_access_exclusive = self.execution_user_access_exclusive.take();
        if let Some(address_identity) = self.address_identity.take() {
            core::mem::forget(address_identity);
        }
        if let Some(proc_table_release) = self.proc_table_release.take() {
            core::mem::forget(proc_table_release);
        }
        core::mem::forget(self);
        if let Some(exclusive) = execution_user_access_exclusive {
            exclusive.quarantine_and_fail_stop();
        }
        proc_group_exit_preclaimed_fail_stop()
    }

    fn holds_exact_release_address_writer(&self, pid: u32, root: u64) -> bool {
        self.pid == pid
            && self.root == root
            && self
                .execution_user_access_exclusive
                .as_ref()
                .is_some_and(|exclusive| exclusive.matches_pid_root(pid, root))
            && self
                .address_identity
                .as_ref()
                .is_some_and(|writer| writer.is_release_writer_bound_exact(pid, root))
            && self
                .proc_table_release
                .as_ref()
                .is_some_and(|reservation| reservation.pid == pid && !reservation.finalized)
    }

    fn proc_entry_is_current_exact(&self, expected: ProcEntry) -> bool {
        if let Some(initial_generation) = self.initial_generation.as_ref() {
            if !initial_generation.selector_closed_exact() {
                return false;
            }
            PROC_TABLE
                .lock()
                .cohort_retirement_entry_exact(initial_generation.identity())
                == Some(expected)
        } else {
            PROC_TABLE.lock().get_opt(self.pid) == Some(expected)
        }
    }

    fn current_entry_and_root_owner_count_exact(&self) -> Option<(ProcEntry, usize)> {
        if let Some(initial_generation) = self.initial_generation.as_ref() {
            let identity = initial_generation.identity();
            if !initial_generation.selector_closed_exact() {
                return None;
            }
            let table = PROC_TABLE.lock();
            let entry = table.cohort_retirement_entry_exact(identity)?;
            Some((entry, table.raw_root_owner_count_exact(identity.root())))
        } else {
            let table = PROC_TABLE.lock();
            let entry = table.get_opt(self.pid)?;
            Some((entry, table.root_owner_count(entry.cr3_phys)))
        }
    }

    fn begin_address_space_teardown_exact<'a>(
        &mut self,
        lifecycle: &'a crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
        reason: u32,
        retire_root: bool,
    ) -> Result<crate::memory::mapping_lease::AddressSpaceTeardownGuard<'a>, ProcError> {
        if let Some(initial_generation) = self.initial_generation.as_mut() {
            initial_generation
                .begin_mapping_teardown_exact(lifecycle, reason, retire_root)
                .map_err(|_| ProcError::Busy)
        } else {
            crate::memory::mapping_lease::begin_address_space_teardown(
                lifecycle,
                self.pid,
                self.root,
                reason,
                retire_root,
            )
            .map_err(|_| ProcError::Busy)
        }
    }
}

/// Borrowed descriptor-traversal custody backed by the already-exclusive
/// Proc address release writer. This is the release-side counterpart of
/// `PinnedAddressSpaceMutationContextV1`: no new reader pin can coexist with
/// the writer, so the writer and ProcTable release reservation remain the
/// exact lifetime authority for every raw descriptor access.
struct PidRuntimeReleaseAddressSpaceContextV1<'a> {
    context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
    runtime_retirement: &'a PidRuntimeGenerationRetirementV1,
    pid: u32,
    expected_entry: ProcEntry,
}

impl<'a> PidRuntimeReleaseAddressSpaceContextV1<'a> {
    fn capture(
        runtime_retirement: &'a PidRuntimeGenerationRetirementV1,
        pid: u32,
        expected_entry: ProcEntry,
    ) -> Option<Self> {
        if expected_entry.cr3_phys == 0
            || expected_entry.l2_low_phys == 0
            || expected_entry.l2_userhi_phys == 0
            || expected_entry.l2_userhi13_phys == 0
            || expected_entry.l2_private_phys.contains(&0)
            || !runtime_retirement.holds_exact_release_address_writer(pid, expected_entry.cr3_phys)
            || !runtime_retirement.proc_entry_is_current_exact(expected_entry)
        {
            return None;
        }
        let tables = crate::arch::aarch64::UserPageTables {
            l0_phys: expected_entry.cr3_phys,
            l2_low_phys: expected_entry.l2_low_phys,
            l2_userhi_phys: expected_entry.l2_userhi_phys,
            l2_userhi13_phys: expected_entry.l2_userhi13_phys,
            l2_private_phys: expected_entry.l2_private_phys,
        };
        let writer = runtime_retirement.address_identity.as_ref()?;
        let context = unsafe {
            crate::arch::aarch64::paging::AddressSpaceMutationContext::from_proc_release_writer_unchecked(
                tables,
                pid,
                writer,
            )
        }?;
        let owner = Self {
            context,
            runtime_retirement,
            pid,
            expected_entry,
        };
        owner.revalidate().then_some(owner)
    }

    const fn context(&self) -> &crate::arch::aarch64::paging::AddressSpaceMutationContext {
        &self.context
    }

    fn revalidate(&self) -> bool {
        self.runtime_retirement
            .holds_exact_release_address_writer(self.pid, self.expected_entry.cr3_phys)
            && self
                .runtime_retirement
                .proc_entry_is_current_exact(self.expected_entry)
    }
}

impl PidRuntimeGenerationRetirementV1 {
    fn permits_proc_release(&self, pid: u32) -> bool {
        self.pid == pid
            && self.initial_generation.as_ref().is_none_or(|generation| {
                generation.identity().full_pid() == pid
                    && generation.identity().root() == self.root
                    && generation.retains_selector_closed_identity_exact()
            })
            && ((self.root == 0 && self.execution_user_access_exclusive.is_none())
                || (self.root != 0
                    && self
                        .execution_user_access_exclusive
                        .as_ref()
                        .is_some_and(|exclusive| exclusive.matches_pid_root(pid, self.root))))
            && self.execution_creation_admission.is_some()
            && self.execution_lifecycle_exit.is_none()
            && self.initial_image_creator_exit.is_none()
            && self.lifecycle_preoffer_committed
            && self.address_identity.is_some()
            && self.scheduler.is_some()
            && self.hint.is_some()
            && self
                .irq
                .as_ref()
                .is_some_and(|irq| irq.exact_members().as_slice() == &[pid])
            && self.proc_table_release.is_some()
            && self.res_table.is_some()
            && self.waitset.is_some()
            && self.reservation.is_some()
            && self
                .event_tx
                .as_ref()
                .is_some_and(|owner| owner.exact_members().as_slice() == &[pid])
            && self
                .lease
                .as_ref()
                .is_some_and(|owner| owner.exact_members().as_slice() == &[pid])
            && self
                .namespace
                .as_ref()
                .is_some_and(|owner| owner.exact_members().as_slice() == &[pid])
            && self
                .log
                .as_ref()
                .is_some_and(|owner| owner.exact_members().as_slice() == &[pid])
            && self.pgfault.as_ref().is_some_and(|owner| {
                owner.exact_members().as_slice() == &[pid]
                    && owner.invalidation_receipts().len() == 1
                    && owner.invalidation_receipts()[0].pid() == pid
                    && matches!(
                        owner.invalidation_receipts()[0].kind(),
                        crate::proc::pgfault::PgfaultTerminalInvalidationKindV1::Vacant
                            | crate::proc::pgfault::PgfaultTerminalInvalidationKindV1::Quiescent
                            | crate::proc::pgfault::PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated
                    )
            })
            && self
                .context
                .as_ref()
                .is_some_and(|owner| owner.exact_members().as_slice() == &[pid])
            && self.cap_table.is_some()
            && crate::sched::config::runtime_generation_terminal_is_drained(pid)
    }

    fn retire_preempt_event_consumer_claims(&self) {
        let res_table = self
            .res_table
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let cap_table = self
            .cap_table
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        crate::sched::retire_preempt_event_consumer_claims(self.pid, res_table, cap_table);
    }

    fn commit_execution_lifecycle_and_preoffer_infallible(&mut self) {
        if self.lifecycle_preoffer_committed {
            proc_group_exit_preclaimed_fail_stop();
        }
        let lifecycle = self
            .execution_lifecycle_exit
            .take()
            .filter(|owner| owner.matches_exact_cohort(core::slice::from_ref(&self.pid)))
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let preoffer = self
            .initial_image_creator_exit
            .take()
            .filter(|owner| owner.matches_exact_cohort(core::slice::from_ref(&self.pid)))
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.creator_notification =
            Some(lifecycle.commit_infallible(core::slice::from_ref(&self.pid)));
        preoffer.commit_infallible(core::slice::from_ref(&self.pid));
        self.lifecycle_preoffer_committed = true;
    }

    /// The release origin takes the owed readiness before the final commit
    /// and delivers it only after that commit and its own guards are gone.
    fn take_creator_notification_infallible(
        &mut self,
    ) -> crate::sched::execution_lifecycle_syscall::PublishedLifecycleCreatorEventNotificationV1
    {
        if !self.lifecycle_preoffer_committed {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.creator_notification
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
    }

    fn clear_creation_admission_before_proc_release(&mut self) {
        self.execution_creation_admission
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .clear_infallible();
    }

    fn finalize_proc_table_release(&mut self) {
        self.address_identity
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .commit_infallible();
        self.proc_table_release
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finalize_after_slot_clear();
    }

    fn release_execution_user_access_exclusive_infallible(&mut self) {
        let incarnation = self.execution_user_access_unregister_incarnation.take();
        let exclusive = match (self.root, self.execution_user_access_exclusive.take()) {
            (0, None) if incarnation.is_none() => return,
            (root, Some(owner)) if root != 0 && owner.matches_pid_root(self.pid, root) => owner,
            _ => proc_group_exit_preclaimed_fail_stop(),
        };
        let Some(incarnation) = incarnation else {
            // Other members still own this root.
            exclusive.release_infallible();
            return;
        };
        if !exclusive.matches_incarnation(incarnation) {
            proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(initial) = self.initial_generation.as_mut() {
            if initial.identity().root() != self.root {
                proc_group_exit_preclaimed_fail_stop();
            }
            initial.finish_execution_user_access_teardown_infallible(exclusive);
        } else {
            exclusive.retire_unbound_infallible();
        }
    }

    fn record_execution_user_access_unregister_infallible(
        &mut self,
        address_space_incarnation: u64,
    ) {
        if self.root == 0
            || address_space_incarnation == 0
            || self.execution_user_access_unregister_incarnation.is_some()
            || self
                .execution_user_access_exclusive
                .as_ref()
                .is_none_or(|exclusive| !exclusive.matches_pid_root(self.pid, self.root))
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.execution_user_access_unregister_incarnation = Some(address_space_incarnation);
    }

    fn abort(mut self) {
        self.abort_in_place();
    }

    fn abort_in_place(&mut self) {
        if self.finished {
            return;
        }
        if self.initial_export_terminal
            || self.detached_image_memory.is_some()
            || self.closed_image_mapping_completion.is_some()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        if self.execution_user_access_unregister_incarnation.is_some() {
            let exclusive = self
                .execution_user_access_exclusive
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            exclusive.quarantine_and_fail_stop();
        }
        if let Some(cap_table) = self.cap_table.take() {
            cap_table.abort();
        }
        if let Some(res_table) = self.res_table.take() {
            res_table.abort();
        }
        drop(self.closed_image_memory.take());
        if let Some(context) = self.context.take() {
            context.abort();
        }
        if let Some(pgfault) = self.pgfault.take() {
            pgfault.abort();
        }
        if let Some(log) = self.log.take() {
            log.abort();
        }
        if let Some(namespace) = self.namespace.take() {
            namespace.abort();
        }
        if let Some(lease) = self.lease.take() {
            lease.abort();
        }
        if let Some(event_tx) = self.event_tx.take() {
            event_tx.abort();
        }
        if let Some(reservation) = self.reservation.take() {
            reservation.abort();
        }
        if let Some(waitset) = self.waitset.take() {
            waitset.abort();
        }
        if let Some(irq) = self.irq.take() {
            irq.abort();
        }
        if let Some(hint) = self.hint.take() {
            hint.abort();
        }
        if let Some(scheduler) = self.scheduler.take() {
            scheduler.abort();
        }
        if let Some(proc_table_release) = self.proc_table_release.take() {
            proc_table_release.abort();
        }
        if self.lifecycle_preoffer_committed {
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(self.initial_image_creator_exit.take());
        drop(self.execution_lifecycle_exit.take());
        drop(self.initial_export.take());
        drop(self.execution_creation_admission.take());
        // Proc identity is nested inside the root-wide execution writer. The
        // writer is the first acquired and therefore the final reversible
        // owner released on abort.
        drop(self.address_identity.take());
        if let Some(exclusive) = self.execution_user_access_exclusive.take() {
            exclusive.release_infallible();
        } else if self.root != 0 {
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(self.root_member_retirement.take());
        self.finished = true;
    }

    fn commit_infallible(mut self) {
        if self.finished
            || self.initial_export.is_some()
            || self.closed_image_memory.is_some()
            || self.detached_image_memory.is_some()
                != self.closed_image_mapping_completion.is_some()
            || self.proc_table_release.is_some()
            || self.address_identity.is_some()
            || self.execution_creation_admission.is_some()
            || self.execution_lifecycle_exit.is_some()
            || self.initial_image_creator_exit.is_some()
            || !self.lifecycle_preoffer_committed
            || self.execution_user_access_exclusive.is_some()
            || self.execution_user_access_unregister_incarnation.is_some()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let reservation = self
            .reservation
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let waitset = self
            .waitset
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let scheduler = self
            .scheduler
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let hint = self
            .hint
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let irq = self
            .irq
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let cap_table = self
            .cap_table
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let pgfault = self
            .pgfault
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let log = self
            .log
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let context = self
            .context
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let namespace = self
            .namespace
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let lease = self
            .lease
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let event_tx = self
            .event_tx
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let res_table = self
            .res_table
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        event_tx.commit_for_reversible_release();
        lease.commit_for_reversible_release();
        namespace.commit_for_reversible_release();
        log.commit_for_reversible_release();
        pgfault.commit_infallible();
        context.commit_for_reversible_release();
        cap_table.commit_for_reversible_release();
        reservation.complete_pre_terminal_infallible();
        waitset.commit_infallible();
        // IRQ bindings stayed logically sealed across every fallible memory
        // retirement step. Clear all captured addresses before the scheduler
        // config generation becomes FREE and before this exact PID can ever
        // be republished.
        irq.commit_infallible();
        hint.commit_infallible();
        scheduler.commit_infallible();
        if let Some(initial_generation) = self.initial_generation.take() {
            initial_generation
                .take_after_terminal_infallible()
                .finish_after_terminal_infallible();
        }
        if let Some(memory) = self.detached_image_memory.take() {
            let completion = self
                .closed_image_mapping_completion
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            let res_pending = res_table.commit_release_terminal_infallible();
            memory.reclaim_after_terminals_infallible(completion, res_pending);
        } else {
            res_table.commit_release_for_reversible_release();
        }
        self.finished = true;
    }
}

impl Drop for PidRuntimeGenerationRetirementV1 {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if self.must_fail_closed_on_release_error()
            && (self.execution_user_access_exclusive.is_some()
                || self.address_identity.is_some()
                || self.proc_table_release.is_some()
                || self.execution_lifecycle_exit.is_some()
                || self.initial_image_creator_exit.is_some()
                || self.lifecycle_preoffer_committed
                || self.execution_user_access_unregister_incarnation.is_some())
        {
            let execution_user_access_exclusive = self.execution_user_access_exclusive.take();
            if let Some(address_identity) = self.address_identity.take() {
                core::mem::forget(address_identity);
            }
            if let Some(proc_table_release) = self.proc_table_release.take() {
                core::mem::forget(proc_table_release);
            }
            if let Some(exclusive) = execution_user_access_exclusive {
                exclusive.quarantine_and_fail_stop();
            }
            proc_group_exit_preclaimed_fail_stop();
        }
        self.abort_in_place();
    }
}

fn prepare_pid_runtime_generation_retirement(
    pid: u32,
) -> Result<PreparedPidRuntimeRetirementV1, ProcError> {
    if !crate::arch::aarch64::usermode::context::context_generation_is_exact(pid) {
        return Err(ProcError::Busy);
    }
    let entry = {
        let table = PROC_TABLE.lock();
        if crate::proc::aarch_registration_core::retirement_child(&table.slots, pid).is_some() {
            return Err(ProcError::Busy);
        }
        table.get_opt(pid).ok_or(ProcError::InvalidPid)?
    };
    let fenced_current = current_pid() == Some(pid)
        && crate::sched::execution_retirement::published_retirement_member_exact(pid);
    // Drain short-lived waitset users before taking any address writer,
    // ProcTable release owner, scheduler seal, hint or IRQ resource.
    let prearmed_waitset = if fenced_current {
        let members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
                .map_err(|_| ProcError::Busy)?;
        let mut outcome = crate::sched::waitset::arm_group_terminal_seal(members)
            .map_err(|_| ProcError::Busy)?
            .try_arm_commit();
        Some(loop {
            use crate::sched::waitset::WaitsetTerminalCommitPrepareOutcomeV1 as State;
            match outcome {
                State::Armed(owner) => break owner,
                State::Pending(pending) => {
                    crate::arch::aarch64::usermode::context::wait_for_interrupt_preserving_exception_return();
                    outcome = pending.retry();
                }
            }
        })
    } else {
        None
    };
    let root = entry.cr3_phys;
    let proc_identity = if root == 0 {
        None
    } else {
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(ProcError::Busy)?;
        if identity.pid != pid || identity.root != root || identity.address_revision == 0 {
            return Err(ProcError::Busy);
        }
        Some(identity)
    };
    let execution_user_access_exclusive = if root == 0 {
        None
    } else {
        let (mapping_root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                .ok_or(ProcError::Busy)?;
        if mapping_root != root || address_space_incarnation == 0 {
            return Err(ProcError::Busy);
        }
        let revision = proc_identity
            .as_ref()
            .ok_or(ProcError::Busy)?
            .address_revision;
        // The release writer is the outermost resource acquisition here.
        // A fenced current thread may share its root with an executing sibling.
        // The quiescent writer waits for actual reader drain and revalidates
        // the exact PID/root/incarnation/revision before granting access.
        let writer = if fenced_current {
            crate::sched::prepare_execution_user_access_quiescent_exclusive(
                pid,
                root,
                address_space_incarnation,
                revision,
            )
        } else {
            crate::sched::prepare_execution_user_access_exclusive(
                pid,
                root,
                address_space_incarnation,
                revision,
            )
        };
        Some(writer.map_err(|_| ProcError::Busy)?)
    };
    let address_identity = crate::proc::execution_address_identity::prepare_release(pid, root)
        .ok_or(ProcError::Busy)?;
    prepare_pid_runtime_generation_retirement_with_preclaimed_release(
        pid,
        entry,
        execution_user_access_exclusive,
        address_identity,
        prearmed_waitset,
        PidRuntimeReleaseFailurePostureV1::ReversibleRollback,
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The fresh-child abort stage that lost its invariant, with the identity
/// it held. Zero identity values were never observed and are not recorded.
#[track_caller]
fn fresh_proc_abort_invariant(
    pid: u32,
    root: u64,
    incarnation: u64,
    revision: u64,
    stage: u64,
    detail: u64,
) -> crate::stop::StopEvidenceV1 {
    use crate::stop::held_key as k;
    let mut evidence =
        crate::stop::StopEvidenceV1::new(crate::stop::ProcStopReason::FreshAbortInvariant)
            .with(k::CODE, stage)
            .with(k::PID, u64::from(pid));
    for (key, value) in [
        (k::ROOT, root),
        (k::INCARNATION, incarnation),
        (k::REVISION, revision),
        (k::DETAIL, detail),
    ] {
        if value != 0 {
            evidence = evidence.with(key, value);
        }
    }
    evidence
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn prepare_pid_runtime_generation_retirement_from_exact_pin(
    pid: u32,
    expected_entry: ProcEntry,
    pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    shared_gate: Option<&crate::sched::SharedCloneRoot>,
) -> Result<PreparedPidRuntimeRetirementV1, crate::stop::StopEvidenceV1> {
    let root = expected_entry.cr3_phys;
    let revision = pin.address_revision();
    if !crate::arch::aarch64::usermode::context::context_generation_is_exact(pid)
        || expected_entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
        || expected_entry.cr3_phys == 0
        || pin.pid() != pid
        || pin.root() != expected_entry.cr3_phys
        || pin.address_revision() == 0
        || !pin.revalidate()
        || PROC_TABLE.lock().get_opt(pid) != Some(expected_entry)
    {
        core::mem::forget(pin);
        return Err(fresh_proc_abort_invariant(pid, root, 0, revision, 2, 0));
    }
    let execution_user_access_exclusive = if expected_entry.cr3_phys == 0 {
        None
    } else {
        let Some((mapping_root, address_space_incarnation)) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
        else {
            core::mem::forget(pin);
            return Err(fresh_proc_abort_invariant(pid, root, 0, revision, 3, 1));
        };
        if mapping_root != expected_entry.cr3_phys || address_space_incarnation == 0 {
            core::mem::forget(pin);
            return Err(fresh_proc_abort_invariant(
                pid,
                root,
                address_space_incarnation,
                revision,
                3,
                2,
            ));
        }
        // This exact fresh child is still CREATING. Its retained address pin
        // is lifetime custody, not a counted execution reader or a mutex.
        // No Mapping/Cap/ProcMem/domain guard is held yet. Drain actual peer
        // readers before the infallible abort takes any terminal resources.
        let exclusive = match shared_gate {
            Some(gate) => gate.prepare_closed_child_abort(&pin, address_space_incarnation),
            None => crate::sched::prepare_execution_user_access_quiescent_exclusive(
                pid,
                expected_entry.cr3_phys,
                address_space_incarnation,
                pin.address_revision(),
            ),
        };
        match exclusive {
            Ok(exclusive) => Some(exclusive),
            Err(error) => {
                let detail = match error {
                    crate::sched::PrepareExecutionUserAccessExclusiveErrorV1::ReadersActive => 1,
                    _ => 2,
                };
                core::mem::forget(pin);
                return Err(fresh_proc_abort_invariant(
                    pid,
                    root,
                    address_space_incarnation,
                    revision,
                    4,
                    detail,
                ));
            }
        }
    };
    let address_identity = match pin.try_upgrade_to_release_writer() {
        Ok(writer) => writer,
        Err(pin) => {
            core::mem::forget(pin);
            return Err(fresh_proc_abort_invariant(pid, root, 0, revision, 5, 0));
        }
    };
    prepare_pid_runtime_generation_retirement_with_preclaimed_release(
        pid,
        expected_entry,
        execution_user_access_exclusive,
        address_identity,
        None,
        PidRuntimeReleaseFailurePostureV1::RetainExactAuthoritiesAndFailStop,
    )
    .map_err(|_| fresh_proc_abort_invariant(pid, root, 0, revision, 6, 0))
}

/// Prepared runtime retirement and the MappingLease lifecycle guard it was
/// prepared under. The caller continues the release under this same guard and
/// never re-acquires lifecycle behind the retained terminal guards.
type PreparedPidRuntimeRetirementV1 = (
    PidRuntimeGenerationRetirementV1,
    crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
);

fn prepare_pid_runtime_generation_retirement_with_preclaimed_release(
    pid: u32,
    entry: ProcEntry,
    execution_user_access_exclusive: Option<crate::sched::PreparedExecutionUserAccessExclusiveV1>,
    address_identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityWriterV1,
    prearmed_waitset: Option<crate::sched::waitset::WaitsetGroupTerminalCommitArmedV1<1>>,
    failure_posture: PidRuntimeReleaseFailurePostureV1,
) -> Result<PreparedPidRuntimeRetirementV1, ProcError> {
    let execution_creation_admission =
        match crate::sched::execution_retirement::reserve_runtime_creation_admission_retirement(
            pid,
            entry.cr3_phys,
            entry.creation_phase,
            &address_identity,
        ) {
            Ok(admission) => admission,
            Err(error) => {
                crate::proc::image_replacement_observer::timing::observe_release_admission(
                    pid,
                    entry.cr3_phys,
                    entry.creation_phase,
                    error,
                );
                close_preclaimed_release_preflight_failure(
                    failure_posture,
                    address_identity,
                    execution_user_access_exclusive,
                );
                return Err(ProcError::Busy);
            }
        };
    let initial_export =
        match crate::protected_endpoint::initial_export::begin_initial_export_retirement(
            pid,
            &address_identity,
            &execution_creation_admission,
        ) {
            Ok(export) => export,
            Err(()) => {
                drop(execution_creation_admission);
                close_preclaimed_release_preflight_failure(
                    failure_posture,
                    address_identity,
                    execution_user_access_exclusive,
                );
                return Err(ProcError::Busy);
            }
        };
    let mut export_dependencies = alloc::vec::Vec::new();
    if initial_export
        .as_ref()
        .is_some_and(|export| !export.append_release_dependencies(&mut export_dependencies))
    {
        drop(initial_export);
        drop(execution_creation_admission);
        close_preclaimed_release_preflight_failure(
            failure_posture,
            address_identity,
            execution_user_access_exclusive,
        );
        return Err(ProcError::Busy);
    }
    let execution_lifecycle_exit =
        match crate::sched::execution_lifecycle::begin_production_execution_lifecycle_pid_exit_v1(
            pid,
        ) {
            Ok(exit) => exit,
            Err(_) => {
                drop(initial_export);
                drop(execution_creation_admission);
                close_preclaimed_release_preflight_failure(
                    failure_posture,
                    address_identity,
                    execution_user_access_exclusive,
                );
                return Err(ProcError::Busy);
            }
        };
    let initial_image_creator_exit =
        match crate::proc::initial_image::begin_initial_image_creator_exit_invalidation_v1(pid) {
            Ok(exit) => exit,
            Err(error) => {
                drop(execution_lifecycle_exit);
                drop(initial_export);
                drop(execution_creation_admission);
                close_preclaimed_release_preflight_failure(
                    failure_posture,
                    address_identity,
                    execution_user_access_exclusive,
                );
                return Err(error);
            }
        };
    let proc_table_release = match reserve_proc_table_release(&PROC_TABLE, pid) {
        Ok(reservation) => {
            PidRuntimeProcTableReleasePreparationV1::new(reservation, failure_posture)
        }
        Err(error) => {
            drop(initial_image_creator_exit);
            drop(execution_lifecycle_exit);
            drop(initial_export);
            drop(execution_creation_admission);
            close_preclaimed_release_preflight_failure(
                failure_posture,
                address_identity,
                execution_user_access_exclusive,
            );
            return Err(error);
        }
    };
    let members = crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
        .map_err(|_| ProcError::Busy)?;
    // The ordinary CapTable admission requires the scheduler publication
    // frontier to be ACTIVE. Reserve it before the scheduler closes that
    // frontier, and retain its rollback owner through every later preflight.
    // Do not hold CAP_TABLES while other terminal domains are being prepared.
    let ordinary_cap_terminal = if initial_export.is_none() {
        Some(crate::cap::table::prepare_generation_terminal(members).map_err(|_| ProcError::Busy)?)
    } else {
        None
    };
    let scheduler = match crate::sched::arch::arm_group_terminal_seal(members) {
        Ok(crate::sched::arch::SchedGroupTerminalArmOutcomeV1::Ready(scheduler)) => scheduler,
        Ok(crate::sched::arch::SchedGroupTerminalArmOutcomeV1::Pending(pending)) => {
            pending.abort();
            return Err(ProcError::Busy);
        }
        Err(_) => return Err(ProcError::Busy),
    };
    let hint = match crate::sched::hint::seal_retiring_members(members.as_slice()) {
        Ok(hint) => hint,
        Err(_) => {
            scheduler.abort();
            return Err(ProcError::Busy);
        }
    };
    let irq = match crate::arch::aarch64::irq::prepare_irq_owner_group_teardown(members) {
        Ok(irq) => irq,
        Err(_) => {
            hint.abort();
            scheduler.abort();
            return Err(ProcError::Busy);
        }
    };
    let waitset = if let Some(owner) = prearmed_waitset {
        if owner.exact_members().as_slice() != members.as_slice() {
            proc_group_exit_preclaimed_fail_stop();
        }
        owner
    } else {
        let waitset_seal = match crate::sched::waitset::arm_group_terminal_seal(members) {
            Ok(waitset) => waitset,
            Err(_) => {
                irq.abort();
                hint.abort();
                scheduler.abort();
                proc_table_release.abort();
                return Err(ProcError::Busy);
            }
        };
        match waitset_seal.try_arm_commit() {
            crate::sched::waitset::WaitsetTerminalCommitPrepareOutcomeV1::Armed(waitset) => waitset,
            crate::sched::waitset::WaitsetTerminalCommitPrepareOutcomeV1::Pending(waitset) => {
                waitset.abort();
                irq.abort();
                hint.abort();
                scheduler.abort();
                proc_table_release.abort();
                return Err(ProcError::Busy);
            }
        }
    };
    let reservation_seal =
        match crate::sched::reservation::prepare_group_exit_terminal::<1>(members.as_slice()) {
            Ok(reservation) => reservation,
            Err(_) => {
                waitset.abort();
                irq.abort();
                hint.abort();
                scheduler.abort();
                proc_table_release.abort();
                return Err(ProcError::Busy);
            }
        };
    if !reservation_seal.operations_drained() {
        reservation_seal.abort();
        waitset.abort();
        irq.abort();
        hint.abort();
        scheduler.abort();
        proc_table_release.abort();
        return Err(ProcError::Busy);
    }
    let reservation = match reservation_seal.arm_terminal_commit() {
        Ok(reservation) => reservation,
        Err((_, reservation)) => {
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let event_tx = match crate::event::tx::arm_group_terminal_seal(members) {
        Ok(event_tx) => event_tx,
        Err(_) => {
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let lease = match crate::cap::lease::arm_group_terminal_seal(members) {
        Ok(lease) => lease,
        Err(_) => {
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let namespace_seal = match crate::namespace::arm_group_terminal_seal(members) {
        Ok(namespace) => namespace,
        Err(_) => {
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let namespace = match namespace_seal.arm_terminal_commit() {
        Ok(namespace) => namespace,
        Err((_, namespace)) => {
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let log_seal = match crate::log::arch::arm_log_group_terminal_seal(members) {
        Ok(log) => log,
        Err(_) => {
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let log = match log_seal.arm_terminal_commit() {
        Ok(log) => log,
        Err((_, log)) => {
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let pgfault_seal = match crate::proc::pgfault::arm_group_terminal_seal(members) {
        Ok(pgfault) => pgfault,
        Err(_) => {
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let pgfault = match pgfault_seal.arm_terminal_commit() {
        Ok(pgfault) => pgfault,
        Err((_, pgfault)) => {
            pgfault.abort();
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    // Every global exclusion the selector closure and teardown need is taken
    // here, after the root writer and before the context/capability terminal
    // guards (lifecycle -> slots -> cohort gate -> registry -> USER_CONTEXTS
    // -> CAP_TABLES); a failure below releases it before any abort.
    let mut exit_locks = AarchPidExitLockCustodyV1::acquire(pid);
    let context_seal =
        match crate::arch::aarch64::usermode::context::arm_context_group_terminal_seal(members) {
            Ok(context) => context,
            Err(_) => {
                drop(exit_locks);
                pgfault.abort();
                log.abort();
                namespace.abort();
                lease.abort();
                event_tx.abort();
                reservation.abort();
                waitset.abort();
                irq.abort();
                hint.abort();
                scheduler.abort();
                proc_table_release.abort();
                return Err(ProcError::Busy);
            }
        };
    let context = match context_seal.arm_terminal_commit() {
        Ok(context) => context,
        Err((_, context)) => {
            drop(exit_locks);
            context.abort();
            pgfault.abort();
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let prepared_memory = (|| -> Result<_, ProcError> {
        if (entry.creation_phase != abi::proc::ENV_CREATION_PHASE_ABORTING
            && entry.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED
            && initial_export.is_none())
            || entry.cr3_phys == 0
        {
            return Ok(None);
        }
        let current = {
            let table = PROC_TABLE.lock();
            if table.get_opt(pid) != Some(entry) {
                return Err(ProcError::Busy);
            }
            // A surviving shared root retains its existing member-only path.
            // Last-owner committed images need the same exact backing/dependency
            // inventory as closed creation cleanup before RES can be reserved.
            if entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                && initial_export.is_none()
                && table.root_owner_count(entry.cr3_phys) > 1
            {
                return Ok(None);
            }
            table.get_opt(pid) == Some(entry) && table.root_owner_count(entry.cr3_phys) == 1
        };
        if !current
            || !address_identity.is_release_writer_bound_exact(pid, entry.cr3_phys)
            || execution_user_access_exclusive
                .as_ref()
                .is_none_or(|owner| !owner.matches_pid_root(pid, entry.cr3_phys))
        {
            return Err(ProcError::Busy);
        }
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                .filter(|(root, incarnation)| *root == entry.cr3_phys && *incarnation != 0)
                .ok_or(ProcError::Busy)?;
        let context = unsafe {
            crate::arch::aarch64::paging::AddressSpaceMutationContext::from_proc_release_writer_unchecked(
                crate::arch::aarch64::UserPageTables {
                    l0_phys: root, l2_low_phys: entry.l2_low_phys,
                    l2_userhi_phys: entry.l2_userhi_phys, l2_userhi13_phys: entry.l2_userhi13_phys,
                    l2_private_phys: entry.l2_private_phys,
                }, pid, &address_identity,
            )
        }.ok_or(ProcError::Busy)?;
        // The actual Proc release reservation, address writer and root execution
        // writer stay owned by this constructor and then by the runtime owner.
        unsafe {
            if let Some(export) = initial_export.as_ref() {
                crate::memory::proc_mem::PreparedClosedImageMemoryRetirementV1::prepare_initial_export(
                    pid, incarnation, context, &export.memory_exclusion(&address_identity, &execution_creation_admission),
                )
            } else {
                crate::memory::proc_mem::PreparedClosedImageMemoryRetirementV1::prepare(pid, incarnation, context)
            }
        }
        .map(Some)
        .map_err(ProcError::Teardown)
    })();
    let resources = prepared_memory.and_then(|memory| {
        let reservation = if let Some(memory) = memory.as_ref() {
            if initial_export.is_some() {
                memory
                    .reserve_resources_with_export_dependencies(&export_dependencies)
                    .map_err(ProcError::Teardown)
            } else {
                memory.reserve_resources().map_err(ProcError::Teardown)
            }
        } else {
            match crate::RES_TABLE.begin_group_exit_reservation(&[pid]) {
                Ok(crate::cap::res_table::ResGroupExitReservationBegin::Owner(owner)) => Ok(owner),
                Ok(crate::cap::res_table::ResGroupExitReservationBegin::Replay(_)) | Err(_) => {
                    Err(ProcError::Busy)
                }
            }
        };
        reservation.map(|reservation| (reservation, memory))
    });
    let (res_table, closed_image_memory) = match resources {
        Ok(owners) => owners,
        Err(_) => {
            drop(exit_locks);
            context.abort();
            pgfault.abort();
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    if !log.res_releases_are_composed(&res_table) {
        drop(exit_locks);
        res_table.abort();
        context.abort();
        pgfault.abort();
        log.abort();
        namespace.abort();
        lease.abort();
        event_tx.abort();
        reservation.abort();
        waitset.abort();
        irq.abort();
        hint.abort();
        scheduler.abort();
        proc_table_release.abort();
        return Err(ProcError::Busy);
    }
    let cap_table_preparation = if let Some(export) = initial_export.as_ref() {
        export.prepare_cap_terminal(&address_identity, &execution_creation_admission)
    } else {
        Ok(ordinary_cap_terminal.unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()))
    };
    let cap_table = match cap_table_preparation {
        Ok(cap_table) => cap_table.arm_terminal_commit(),
        Err(_) => {
            drop(exit_locks);
            res_table.abort();
            context.abort();
            pgfault.abort();
            log.abort();
            namespace.abort();
            lease.abort();
            event_tx.abort();
            reservation.abort();
            waitset.abort();
            irq.abort();
            hint.abort();
            scheduler.abort();
            proc_table_release.abort();
            return Err(ProcError::Busy);
        }
    };
    let mut retirement = PidRuntimeGenerationRetirementV1 {
        finished: false,
        pid,
        root: entry.cr3_phys,
        failure_posture,
        root_member_retirement: None,
        closed_image_memory,
        detached_image_memory: None,
        closed_image_mapping_completion: None,
        initial_generation: None,
        initial_export,
        initial_export_terminal: false,
        execution_user_access_exclusive,
        execution_user_access_unregister_incarnation: None,
        execution_creation_admission: Some(execution_creation_admission),
        execution_lifecycle_exit: Some(execution_lifecycle_exit),
        initial_image_creator_exit: Some(initial_image_creator_exit),
        lifecycle_preoffer_committed: false,
        creator_notification: None,
        address_identity: Some(address_identity),
        scheduler: Some(scheduler),
        hint: Some(hint),
        irq: Some(irq),
        proc_table_release: Some(proc_table_release.into_retirement()),
        res_table: Some(res_table),
        waitset: Some(waitset),
        reservation: Some(reservation),
        event_tx: Some(event_tx),
        lease: Some(lease),
        namespace: Some(namespace),
        log: Some(log),
        pgfault: Some(pgfault),
        context: Some(context),
        cap_table: Some(cap_table),
    };
    let initial_generation = exit_locks.prepare_initial_generation_retirement(pid, entry.cr3_phys);
    let lifecycle = exit_locks.into_lifecycle();
    match initial_generation {
        Ok(Some(initial_generation)) => {
            retirement.initial_generation = Some(initial_generation);
            retirement.failure_posture =
                PidRuntimeReleaseFailurePostureV1::RetainExactAuthoritiesAndFailStop;
        }
        Ok(None) => {}
        Err(()) => {
            drop(lifecycle);
            if retirement.must_fail_closed_on_release_error() {
                retirement.fail_stop_preserving_preclaimed_release();
            }
            retirement.abort();
            return Err(ProcError::Busy);
        }
    }
    Ok((retirement, lifecycle))
}

/// Composite owner for one initial-image Proc registration that is still
/// absent from every public Proc lookup.
///
/// The owner reserves the exact PID generation, address-identity writer,
/// creation-admission word, and all generation-indexed runtime domains.  Its
/// only publication path requires a `CREATING` entry and returns the exact
/// non-Copy address pin acquired before Proc visibility.  Dropping it rolls
/// every reversible reservation back in generation-safe order.
#[must_use = "initial-image registration must publish closed or roll back invisibly"]
pub(crate) struct ProcInitialImageRegistrationReservationV1 {
    registration: Option<ProcTableRegistrationReservationV1<'static>>,
    runtime_claims: Option<AarchUnpublishedRuntimeClaimsOwnerV1>,
    cap_table_claim: Option<crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1>,
    initial_export_attach: Option<crate::memory::mapping_lease::PreparedInitialImageExportAttachV1>,
    initial_export:
        Option<crate::protected_endpoint::initial_export::PreparedInitialImageExportBundleV1>,
    readonly_cap_commitment: Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1>,
}

impl ProcInitialImageRegistrationReservationV1 {
    pub(crate) fn capture_readonly_cap_commitment(
        &mut self,
        input_digest: abi::proof::Digest256,
    ) -> Result<(), ProcError> {
        if self.readonly_cap_commitment.is_some() {
            return Err(ProcError::Busy);
        }
        let commitment = self
            .unpublished_user_tables_mut()?
            .capture_readonly_cap_commitment(input_digest)
            .ok_or(ProcError::Busy)?;
        self.readonly_cap_commitment = Some(commitment);
        Ok(())
    }
    pub(crate) fn take_readonly_cap_commitment(
        &mut self,
    ) -> Option<crate::cap::initial_image_readonly::SealedReadOnlyCapsV1> {
        self.readonly_cap_commitment.take()
    }
    pub(crate) fn prepare_initial_export(
        &mut self,
        creator_pid: u32,
        abort_claim: &crate::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
        request: &abi::initial_image_export::InitialImageExportRequestV1,
        namespace: abi::namespace::NamespaceId,
        creation_input_digest: abi::proof::Digest256,
        base: &[u8],
    ) -> Result<alloc::vec::Vec<u8>, ProcError> {
        if self.initial_export_attach.is_some() || self.initial_export.is_some() {
            return Err(ProcError::Busy);
        }
        let cap_count = abi::initial_image_export::initial_image_export_base_cap_count_v1(base)
            .map_err(|_| ProcError::Busy)?;
        let len = base
            .len()
            .checked_add(abi::initial_image_export::INITIAL_IMAGE_EXPORT_BOOTINFO_GROWTH_V1)
            .ok_or(ProcError::Busy)?;
        let mut final_bytes = alloc::vec::Vec::new();
        final_bytes
            .try_reserve_exact(len)
            .map_err(|_| ProcError::Busy)?;
        final_bytes.resize(len, 0);
        let mut attach = crate::memory::mapping_lease::prepare_initial_image_export_attach(self)
            .map_err(|_| ProcError::Busy)?;
        let export =
            crate::protected_endpoint::initial_export::PreparedInitialImageExportBundleV1::prepare(
                self,
                &mut attach,
                creator_pid,
                abort_claim,
                request,
                namespace,
                creation_input_digest,
                cap_count,
            )
            .map_err(|_| ProcError::Busy)?;
        abi::initial_image_export::encode_initial_image_export_final_bootinfo_v1(
            base,
            export.grant(),
            &export.capabilities(),
            &mut final_bytes,
        )
        .map_err(|_| ProcError::Busy)?;
        self.initial_export_attach = Some(attach);
        self.initial_export = Some(export);
        Ok(final_bytes)
    }

    /// Revalidate the actual invisible registration and its retained domain
    /// claims. Copyable planned identities cannot manufacture this borrow.
    pub(crate) fn initial_export_attach_claims_are_current(&self) -> bool {
        let Some(registration) = self.registration.as_ref() else {
            return false;
        };
        let Some(planned) = registration.planned_address_identity() else {
            return false;
        };
        !registration.finalized
            && core::ptr::eq(registration.table, &PROC_TABLE)
            && registration.execution_creation_admission.is_some()
            && registration.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
            && planned.pid == registration.pid
            && planned.root == registration.entry.cr3_phys
            && planned.address_revision != 0
            && {
                let (index, generation) = decode_pid(planned.pid);
                registration
                    .table
                    .lock()
                    .slots
                    .get(index)
                    .is_some_and(|slot| {
                        !slot.used
                            && slot.registration_reserved
                            && !slot.retirement_reserved
                            && slot.generation == generation
                            && slot.cohort_identity.is_none()
                    })
            }
            && registration
                .unpublished_user_tables
                .as_ref()
                .is_some_and(|owner| {
                    let tables = owner.tables();
                    tables.l0_phys == registration.entry.cr3_phys
                        && tables.l2_low_phys == registration.entry.l2_low_phys
                        && tables.l2_userhi_phys == registration.entry.l2_userhi_phys
                        && tables.l2_userhi13_phys == registration.entry.l2_userhi13_phys
                        && tables.l2_private_phys == registration.entry.l2_private_phys
                })
            && self
                .runtime_claims
                .as_ref()
                .is_some_and(|owner| owner.matches_exact(planned.pid))
            && self
                .cap_table_claim
                .as_ref()
                .is_some_and(|owner| owner.resident_exact())
    }

    pub(crate) fn borrow_initial_export_cap_table(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<crate::cap::table::CapTableUnpublishedGenerationBindingV1<'_>, ProcError> {
        if !self.initial_export_attach_claims_are_current()
            || self.planned_address_identity().is_none_or(|planned| {
                planned.pid != identity.full_pid() || planned.root != identity.root()
            })
            || self.registration.as_ref().and_then(|registration| {
                registration
                    .unpublished_user_tables
                    .as_ref()
                    .and_then(|owner| owner.root_generation())
            }) != Some(identity.root_generation())
        {
            return Err(ProcError::Busy);
        }
        self.cap_table_claim
            .as_mut()
            .ok_or(ProcError::Busy)?
            .bind_initial_image_once_exact(identity)
            .map_err(|_| ProcError::Busy)
    }

    pub(crate) fn pid(&self) -> u32 {
        self.registration
            .as_ref()
            .map(ProcTableRegistrationReservationV1::pid)
            .unwrap_or(0)
    }

    pub(crate) fn planned_address_identity(
        &self,
    ) -> Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1> {
        self.registration
            .as_ref()
            .and_then(ProcTableRegistrationReservationV1::planned_address_identity)
    }

    /// Mutate the exact unpublished hierarchy while the Proc slot and its
    /// closed initial-image transaction are still unobservable.
    pub(crate) fn unpublished_user_tables_mut(
        &mut self,
    ) -> Result<&mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1, ProcError>
    {
        self.registration
            .as_mut()
            .and_then(ProcTableRegistrationReservationV1::unpublished_user_tables_mut)
            .ok_or(ProcError::Busy)
    }

    pub(crate) fn bind_creation_authority(
        &mut self,
        creator_pid: u32,
        abort_res_id: u32,
        abort_generation: u16,
    ) -> Result<(), ProcError> {
        let registration = self.registration.as_mut().ok_or(ProcError::Busy)?;
        let mut entry = registration.entry();
        if !abi::proc::exact_pid_identity_is_valid_v1(creator_pid)
            || creator_pid == registration.pid()
            || abort_res_id == 0
            || abort_generation == 0
            || entry.cr3_phys == 0
            || entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || entry.creation_creator_pid != 0
            || entry.creation_abort_res_id != 0
            || entry.creation_abort_generation != 0
            || entry.creation_root != 0
        {
            return Err(ProcError::InvalidPid);
        }
        entry.creation_creator_pid = creator_pid;
        entry.creation_abort_res_id = abort_res_id;
        entry.creation_abort_generation = abort_generation;
        entry.creation_root = entry.cr3_phys;
        registration.replace_initial_creating_entry(entry)
    }

    pub(crate) fn publish_creating(
        mut self,
    ) -> Result<
        (
            u32,
            crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        ),
        ProcError,
    > {
        let registration = self.registration.as_ref().ok_or(ProcError::Busy)?;
        let pid = registration.pid();
        let entry = registration.entry();
        if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
            || self.initial_export.is_some() != self.initial_export_attach.is_some()
            || entry.cr3_phys == 0
            || !registration.unpublished_transfer_is_current()
            || !self
                .runtime_claims
                .as_ref()
                .is_some_and(|owner| owner.matches_exact(pid))
            || !self
                .cap_table_claim
                .as_ref()
                .is_some_and(|owner| owner.resident_exact())
        {
            return Err(ProcError::Busy);
        }
        let mut initial_export = self.initial_export.take();
        if let Some(export) = initial_export.as_mut() {
            let prepared = self
                .initial_export_attach
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            match crate::memory::mapping_lease::commit_initial_image_export_attach_exact(
                prepared,
                &mut self,
                export.mappings(),
            ) {
                Ok(lease) => export.retain_committed_lease(lease),
                Err((_error, prepared)) => {
                    self.initial_export_attach = Some(prepared);
                    self.initial_export = initial_export;
                    return Err(ProcError::Busy);
                }
            }
        } else if self.initial_export_attach.is_some() {
            return Err(ProcError::Busy);
        } else if let Some(identity) = mapping_lease_identity(entry) {
            let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
            if !crate::memory::mapping_lease::unpublished_root_install_allowed(
                &lifecycle,
                entry.cr3_phys,
            ) {
                return Err(ProcError::Busy);
            }
            self.registration
                .as_mut()
                .ok_or(ProcError::Busy)?
                .prepare_root_member_publication()?;
            if crate::memory::mapping_lease::attach_pid(&lifecycle, pid, identity).is_err() {
                return Err(ProcError::Busy);
            }
        }
        let registration = self.registration.take().unwrap_or_else(|| {
            proc_group_exit_preclaimed_fail_stop();
        });
        let mut runtime_claims = self.runtime_claims.take().unwrap_or_else(|| {
            proc_group_exit_preclaimed_fail_stop();
        });
        let cap_table_claim = self.cap_table_claim.take().unwrap_or_else(|| {
            proc_group_exit_preclaimed_fail_stop();
        });
        runtime_claims.active = false;
        Ok(registration.publish_initial_creating_infallible(cap_table_claim, initial_export))
    }
}

impl Drop for ProcInitialImageRegistrationReservationV1 {
    fn drop(&mut self) {
        drop(self.initial_export.take());
        drop(self.initial_export_attach.take());
        drop(self.cap_table_claim.take());
        drop(self.runtime_claims.take());
        drop(self.registration.take());
    }
}

fn finish_initial_image_registration_reservation(
    mut registration: ProcTableRegistrationReservationV1<'static>,
    unpublished: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<ProcInitialImageRegistrationReservationV1, ProcError> {
    if let Err((error, unpublished)) = registration.attach_unpublished_user_tables(unpublished) {
        registration.abort();
        if let Err(unpublished) = unpublished.reclaim_unpublished() {
            core::mem::forget(unpublished);
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(error);
    }
    let pid = registration.pid();
    let runtime_claims = match claim_aarch_runtime_generation_without_cap_table(pid) {
        Ok(owner) => owner,
        Err(error) => {
            registration.abort();
            return Err(error);
        }
    };
    let Some(cap_table_claim) =
        crate::cap::table::CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid)
    else {
        drop(runtime_claims);
        registration.abort();
        return Err(ProcError::Busy);
    };
    Ok(ProcInitialImageRegistrationReservationV1 {
        registration: Some(registration),
        runtime_claims: Some(runtime_claims),
        cap_table_claim: Some(cap_table_claim),
        initial_export_attach: None,
        initial_export: None,
        readonly_cap_commitment: None,
    })
}

pub(crate) fn reserve_dynamic_initial_image_registration(
    entry: ProcEntry,
    unpublished: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<ProcInitialImageRegistrationReservationV1, ProcError> {
    if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING || entry.cr3_phys == 0 {
        if let Err(unpublished) = unpublished.reclaim_unpublished() {
            core::mem::forget(unpublished);
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::InvalidPid);
    }
    let registration = match reserve_proc_table_alloc_registration_with_entry(&PROC_TABLE, entry) {
        Ok(registration) => registration,
        Err(error) => {
            if let Err(unpublished) = unpublished.reclaim_unpublished() {
                core::mem::forget(unpublished);
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(error);
        }
    };
    finish_initial_image_registration_reservation(registration, unpublished)
}

pub(crate) fn reserve_exact_initial_image_registration(
    pid: u32,
    entry: ProcEntry,
    unpublished: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<ProcInitialImageRegistrationReservationV1, ProcError> {
    if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING || entry.cr3_phys == 0 {
        if let Err(unpublished) = unpublished.reclaim_unpublished() {
            core::mem::forget(unpublished);
            proc_group_exit_preclaimed_fail_stop();
        }
        return Err(ProcError::InvalidPid);
    }
    let registration = match reserve_proc_table_registration(&PROC_TABLE, pid, entry) {
        Ok(registration) => registration,
        Err(error) => {
            if let Err(unpublished) = unpublished.reclaim_unpublished() {
                core::mem::forget(unpublished);
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(error);
        }
    };
    finish_initial_image_registration_reservation(registration, unpublished)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FreshProcAddressSpaceStateV1 {
    ReservedClosed,
    BuildingUnpublished,
    PublishedOwned,
    Runnable,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl FreshProcAddressSpaceStateV1 {
    const fn allows_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::ReservedClosed, Self::BuildingUnpublished)
                | (Self::BuildingUnpublished, Self::PublishedOwned)
                | (Self::PublishedOwned, Self::Runnable)
        )
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FreshProcAddressSpaceCustodyV1 {
    ExactUnpublishedHierarchy,
    SharedPublishedHierarchy,
}

/// Retained registration/runtime reservation prefix for the exact-two AArch64
/// compositor. ProcTable is acquired before the runtime registry and both
/// writers remain held through hidden materialization.
#[must_use = "the prepared AArch64 pair composite must materialize or roll back exactly"]
struct AarchPreparedInitialGenerationPairCompositeReservationV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    entries: AarchInitialGenerationProcEntryPairV1,
    registrations: [Option<ProcTableRegistrationReservationV1<'static>>;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    table: Option<MutexGuard<'static, ProcTable>>,
    runtime_reservation: Option<AarchInitialGenerationRuntimeCustodyPairReservationV1>,
    armed: bool,
}

impl AarchPreparedInitialGenerationPairCompositeReservationV1 {
    fn try_new_exact(
        identities: AarchInitialGenerationIdentityPairV1,
        entries: AarchInitialGenerationProcEntryPairV1,
        registrations: [ProcTableRegistrationReservationV1<'static>;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    ) -> Result<
        Self,
        [ProcTableRegistrationReservationV1<'static>;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    > {
        if !aarch_initial_generation_pair_identities_are_exact(identities) {
            return Err(registrations);
        }
        let table = PROC_TABLE.lock();
        if !aarch_hidden_proc_slot_pair_can_stage_exact(&table, identities, entries) {
            drop(table);
            return Err(registrations);
        }
        let runtime_reservation =
            match AarchInitialGenerationRuntimeCustodyPairReservationV1::prepare_pair_exact(
                identities,
            ) {
                Some(reservation) => reservation,
                None => {
                    drop(table);
                    return Err(registrations);
                }
            };
        let [first, second] = registrations;
        let owner = Self {
            identities,
            entries,
            registrations: [Some(first), Some(second)],
            table: Some(table),
            runtime_reservation: Some(runtime_reservation),
            armed: true,
        };
        if !owner.retained_before_materialization_exact() {
            core::mem::forget(owner);
            proc_group_exit_preclaimed_fail_stop();
        }
        Ok(owner)
    }

    fn retained_before_materialization_exact(&self) -> bool {
        self.armed
            && self.registrations.iter().all(Option::is_some)
            && self.table.as_ref().is_some_and(|table| {
                aarch_hidden_proc_slot_pair_can_stage_exact(table, self.identities, self.entries)
            })
            && self
                .runtime_reservation
                .as_ref()
                .is_some_and(AarchInitialGenerationRuntimeCustodyPairReservationV1::reserved_exact)
    }

    fn rollback_before_materialization_infallible(
        mut self,
    ) -> [ProcTableRegistrationReservationV1<'static>; 2] {
        if !self.retained_before_materialization_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(
            self.runtime_reservation
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
        );
        drop(
            self.table
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
        );
        let registrations = core::array::from_fn(|ordinal| {
            self.registrations[ordinal]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
        });
        self.armed = false;
        registrations
    }
}

impl Drop for AarchPreparedInitialGenerationPairCompositeReservationV1 {
    fn drop(&mut self) {
        if self.armed
            || self.table.is_some()
            || self.runtime_reservation.is_some()
            || self.registrations.iter().any(Option::is_some)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Hidden ProcSlot/runtime pair under the retained writer order.
#[must_use = "the hidden AArch64 pair composite must cross one selector or roll back"]
struct AarchHiddenInitialGenerationPairCompositeV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    registrations: [Option<ProcTableRegistrationReservationV1<'static>>;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    proc_slots: Option<AarchHiddenProcSlotPairPublicationV1>,
    runtime: Option<AarchInitialGenerationRuntimeCustodyPairReservationV1>,
    armed: bool,
}

impl AarchHiddenInitialGenerationPairCompositeV1 {
    fn materialize_prepared_before_selector_cas_infallible(
        mut prepared: AarchPreparedInitialGenerationPairCompositeReservationV1,
        custodies: AarchHiddenInitialGenerationRuntimeCustodyPairV1,
        closed_gate: &AarchInitialGenerationPairClosedExecutionGateWitnessV1<'_>,
    ) -> Self {
        if !prepared.retained_before_materialization_exact()
            || !closed_gate.revalidate_exact()
            || closed_gate.identities() != prepared.identities
            || custodies
                .iter()
                .zip(prepared.identities)
                .any(|(custody, identity)| {
                    custody.identity != identity
                        || custody.visible_retained
                        || !custody.identity_is_exact()
                })
        {
            core::mem::forget(prepared);
            core::mem::forget(custodies);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut runtime = prepared
            .runtime_reservation
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        runtime.materialize_hidden_pair_before_selector_cas_infallible(custodies);
        let proc_slots =
            AarchHiddenProcSlotPairPublicationV1::
                stage_pair_with_retained_table_after_preflight_infallible(
                    prepared
                        .table
                        .take()
                        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                    prepared.identities,
                    prepared.entries,
                    closed_gate,
                );
        let registrations = [
            prepared.registrations[0]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            prepared.registrations[1]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
        ];
        prepared.armed = false;
        let hidden = Self {
            identities: prepared.identities,
            registrations: registrations.map(Some),
            proc_slots: Some(proc_slots),
            runtime: Some(runtime),
            armed: true,
        };
        if !hidden.hidden_exact() {
            core::mem::forget(hidden);
            proc_group_exit_preclaimed_fail_stop();
        }
        hidden
    }

    fn hidden_exact(&self) -> bool {
        self.armed
            && self.registrations.iter().all(Option::is_some)
            && self.proc_slots.as_ref().is_some_and(|proc_slots| {
                proc_slots.identities == self.identities && proc_slots.hidden_exact()
            })
            && self.runtime.as_ref().is_some_and(|runtime| {
                runtime.identities == self.identities && runtime.hidden_exact()
            })
    }

    /// Exact post-CAS/pre-local-transition state for the pair.
    ///
    /// The generic selector is already published here, so the pre-CAS
    /// `hidden_exact` predicate must be false. The runtime owner remains
    /// locally hidden while the Proc slots prove the matching positive
    /// selector admissions under their retained table writer.
    fn selector_published_hidden_exact(&self) -> bool {
        self.armed
            && self.registrations.iter().all(Option::is_some)
            && self.proc_slots.as_ref().is_some_and(|proc_slots| {
                proc_slots.identities == self.identities
                    && proc_slots.selector_published_hidden_exact()
            })
            && self.runtime.as_ref().is_some_and(|runtime| {
                runtime.identities == self.identities && runtime.hidden_exact()
            })
    }

    fn with_hidden_mapping_lease_pair_read_witness_infallible(
        &self,
        lifecycle: &crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
        apply: impl for<'witness> FnOnce(
            crate::memory::mapping_lease::HiddenUnpublishedPidAttachPairReadWitnessV1<'witness>,
        ),
    ) {
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.runtime
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .with_hidden_mapping_lease_pair_read_witness_infallible(lifecycle, apply);
        if !self.hidden_exact() {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn rollback_hidden_infallible(
        mut self,
    ) -> (
        AarchHiddenInitialGenerationRuntimeCustodyPairV1,
        [ProcTableRegistrationReservationV1<'static>; 2],
    ) {
        if !self.hidden_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.proc_slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .rollback_hidden_infallible();
        let custodies = self
            .runtime
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .rollback_before_selector_infallible()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let registrations = core::array::from_fn(|ordinal| {
            self.registrations[ordinal]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
        });
        self.armed = false;
        (custodies, registrations)
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
        page_tables: [&crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    ) -> AarchInitialGenerationRuntimeCustodyPairReservationV1 {
        if !self.selector_published_hidden_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut proc_slots = self
            .proc_slots
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let mut runtime = self
            .runtime
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        proc_slots.enter_visible_retained_ownership_infallible();
        runtime.enter_visible_retained_ownership_infallible(commit_identity, page_tables);
        let table = proc_slots
            .table
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        for ordinal in 0..AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1 {
            self.registrations[ordinal]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .finish_pair_hidden_handoff_under_retained_table_infallible(
                    table,
                    self.identities[ordinal],
                );
        }
        proc_slots.finish_runtime_handoff_infallible();
        self.armed = false;
        runtime
    }
}

impl Drop for AarchHiddenInitialGenerationPairCompositeV1 {
    fn drop(&mut self) {
        if self.armed
            || self.proc_slots.is_some()
            || self.runtime.is_some()
            || self.registrations.iter().any(Option::is_some)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[must_use = "the prepared AArch64 pair member must enter its exact head/follower cohort"]
struct AarchPreparedInitialGenerationPairMemberV1 {
    spawn_endpoint: AarchInitialSpawnEndpointMemberV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission:
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    mapping_incarnation: u64,
    execution_user_access: crate::sched::PreparedExecutionUserAccessRootRegistrationV1,
    creation_phase: u8,
}

/// Hidden runtime custody coupled to a borrow of the still-closed resident
/// pair gate. Consuming this wrapper is the only pair-member raw COMMITTED
/// staging path before the common selector attempt.
#[must_use = "the closed-gate runtime member must enter its exact hidden pair custody"]
struct AarchClosedGateHiddenRuntimeGenerationPairMemberV1<'gate, 'pending> {
    runtime: AarchHiddenRuntimeGenerationPairMemberCohortCustodiesV1,
    closed_gate: &'gate AarchInitialGenerationPairClosedExecutionGateWitnessV1<'pending>,
}

impl AarchPreparedInitialGenerationPairMemberV1 {
    fn revalidate_exact(&self) -> bool {
        self.spawn_endpoint.custody_is_exact(self.identity)
            && self.memory.identity() == self.identity
            && self.memory.revalidate_prepared_exact()
            && self.address_identity.generation_identity() == self.identity
            && self.creation_admission.identity() == self.identity
            && self.execution_user_access.generation_identity() == Some(self.identity)
            && self.execution_user_access.root() == self.identity.root()
            && self.mapping_incarnation != 0
            && self.mapping_incarnation == self.execution_user_access.address_space_incarnation()
            && self.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
    }

    fn rollback_before_materialization_infallible(
        self,
        page_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let Self {
            spawn_endpoint,
            identity: _,
            memory,
            address_identity,
            creation_admission,
            mapping_incarnation: _,
            execution_user_access,
            creation_phase: _,
        } = self;
        drop(execution_user_access);
        memory.rollback_before_selector_infallible(page_tables);
        drop(spawn_endpoint);
        drop(creation_admission);
        drop(address_identity);
    }

    fn into_hidden_runtime_member_infallible(
        self,
        runtime: AarchClosedGateHiddenRuntimeGenerationPairMemberV1<'_, '_>,
        mapping_lease: crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1,
    ) -> AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1 {
        if !self.revalidate_exact()
            || !runtime.closed_gate.retains_member_exact(self.identity)
            || !runtime.runtime.identity_is_exact(self.identity)
            || mapping_lease.generation_identity() != self.identity
            || mapping_lease.address_space_incarnation() != self.mapping_incarnation
        {
            core::mem::forget(mapping_lease);
            core::mem::forget(runtime);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let AarchClosedGateHiddenRuntimeGenerationPairMemberV1 {
            runtime,
            closed_gate: _,
        } = runtime;
        let Self {
            spawn_endpoint,
            identity,
            mut memory,
            address_identity,
            creation_admission,
            mapping_incarnation: _,
            execution_user_access,
            creation_phase: _,
        } = self;
        let address_identity = address_identity.finish_hidden_staging_infallible();
        let address_pin = address_identity
            .pin_hidden_exact()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let creation_admission = creation_admission
            .finish_hidden_staging_infallible(abi::proc::ENV_CREATION_PHASE_COMMITTED);
        if execution_user_access.root() != identity.root()
            || execution_user_access.address_space_incarnation()
                != mapping_lease.address_space_incarnation()
        {
            core::mem::forget(mapping_lease);
            core::mem::forget(execution_user_access);
            core::mem::forget(runtime);
            core::mem::forget(address_identity);
            core::mem::forget(address_pin);
            core::mem::forget(creation_admission);
            core::mem::forget(memory);
            proc_group_exit_preclaimed_fail_stop();
        }
        memory.materialize_hidden_proc_mem_infallible();
        let hidden = AarchHiddenInitialGenerationPairMemberRuntimeCustodyV1 {
            spawn_endpoint,
            identity,
            mapping_lease,
            execution_user_access,
            runtime,
            address_identity,
            address_pin,
            creation_admission,
            memory,
            visible_retained: false,
        };
        if !hidden.identity_is_exact() {
            core::mem::forget(hidden);
            proc_group_exit_preclaimed_fail_stop();
        }
        hidden
    }
}

#[must_use = "the exact AArch64 pair head must materialize, roll back, or remain quarantined"]
struct AarchPreparedInitialGenerationPairHeadV1 {
    page_tables:
        crate::arch::aarch64::paging::AarchPreparedBootInfoSealedUserPageTablesTransferPairV1,
    runtime_claims: AarchUnpublishedRuntimeGenerationPairClaimsV1,
    composite_reservation: AarchPreparedInitialGenerationPairCompositeReservationV1,
    mapping_prepared_pair:
        crate::memory::mapping_lease::RetainedLifecyclePreparedUnpublishedPidAttachPairV1,
    pre_common_rollback:
        crate::arch::aarch64::paging::AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
}

enum AarchInitialGenerationPairResourceStateV1 {
    PreparedHead {
        member: AarchPreparedInitialGenerationPairMemberV1,
        head: AarchPreparedInitialGenerationPairHeadV1,
    },
    PreparedFollower {
        member: AarchPreparedInitialGenerationPairMemberV1,
    },
    HiddenHead {
        lifecycle: crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
        page_tables:
            crate::arch::aarch64::paging::AarchPreparedBootInfoSealedUserPageTablesTransferPairV1,
        composite: AarchHiddenInitialGenerationPairCompositeV1,
        pre_common_rollback:
            crate::arch::aarch64::paging::AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    },
    HiddenFollower,
    VisibleHead {
        runtime: AarchInitialGenerationRuntimeCustodyPairReservationV1,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
    },
    VisibleFollower {
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
    },
    Terminal,
}

#[must_use = "the AArch64 pair resource must remain in its exact generic cohort"]
pub(crate) struct AarchInitialGenerationPairResourceOwnersV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ordinal: u8,
    bootinfo_seal_digest: [u8; 32],
    state: alloc::boxed::Box<Option<AarchInitialGenerationPairResourceStateV1>>,
    armed: bool,
}

fn aarch_initial_generation_pair_resource_shape_is_exact(
    resources: &[AarchInitialGenerationPairResourceOwnersV1;
         AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) -> bool {
    resources[0].armed
        && resources[1].armed
        && resources[0].identities == resources[1].identities
        && resources[0].identity == resources[0].identities[0]
        && resources[1].identity == resources[0].identities[1]
        && resources[0].ordinal == 0
        && resources[1].ordinal == 1
        && resources[0].bootinfo_seal_digest != [0; 32]
        && resources[1].bootinfo_seal_digest != [0; 32]
        && aarch_initial_generation_pair_identities_are_exact(resources[0].identities)
}

impl AarchInitialGenerationPairResourceOwnersV1 {
    fn prepared_pair_exact(
        identities: AarchInitialGenerationIdentityPairV1,
        members: [AarchPreparedInitialGenerationPairMemberV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        head: AarchPreparedInitialGenerationPairHeadV1,
    ) -> Result<
        [Self; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        (
            [AarchPreparedInitialGenerationPairMemberV1;
                AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
            AarchPreparedInitialGenerationPairHeadV1,
        ),
    > {
        if !aarch_initial_generation_pair_identities_are_exact(identities)
            || members
                .iter()
                .zip(identities)
                .any(|(member, identity)| member.identity != identity || !member.revalidate_exact())
            || !head.runtime_claims.revalidate_exact()
            || head.runtime_claims.identities != identities
            || !head.mapping_prepared_pair.retained_exact(identities)
            || !head
                .composite_reservation
                .retained_before_materialization_exact()
        {
            return Err((members, head));
        }
        let bootinfo_seal_digests = identities.map(|identity| {
            head.page_tables
                .bootinfo_seal_digest_exact(identity)
                .unwrap_or([0; 32])
        });
        if bootinfo_seal_digests
            .iter()
            .any(|digest| *digest == [0; 32])
        {
            return Err((members, head));
        }
        // The generic cohort moves each participant through multiple rollback
        // states by value. Reserve stable storage once, before consuming any
        // member; all later state transitions and rollback stay infallible.
        let Ok(mut first_state) = alloc::boxed::Box::try_new(None) else {
            return Err((members, head));
        };
        let Ok(mut second_state) = alloc::boxed::Box::try_new(None) else {
            return Err((members, head));
        };
        let [first, second] = members;
        *first_state = Some(AarchInitialGenerationPairResourceStateV1::PreparedHead {
            member: first,
            head,
        });
        *second_state =
            Some(AarchInitialGenerationPairResourceStateV1::PreparedFollower { member: second });
        let resources = [
            Self {
                identities,
                identity: identities[0],
                ordinal: 0,
                bootinfo_seal_digest: bootinfo_seal_digests[0],
                state: first_state,
                armed: true,
            },
            Self {
                identities,
                identity: identities[1],
                ordinal: 1,
                bootinfo_seal_digest: bootinfo_seal_digests[1],
                state: second_state,
                armed: true,
            },
        ];
        if !aarch_initial_generation_pair_resource_shape_is_exact(&resources) {
            core::mem::forget(resources);
            proc_group_exit_preclaimed_fail_stop();
        }
        Ok(resources)
    }

    fn materialize_pair_before_selector_cas_infallible(
        resources: &mut [Self; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
        closed_gate: &AarchInitialGenerationPairClosedExecutionGateWitnessV1<'_>,
    ) {
        if !aarch_initial_generation_pair_resource_shape_is_exact(resources)
            || !closed_gate.revalidate_exact()
            || closed_gate.identities() != resources[0].identities
            || commit_identity.participant_count()
                != u8::try_from(AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1)
                    .unwrap_or(u8::MAX)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let AarchInitialGenerationPairResourceStateV1::PreparedHead {
            member: first_member,
            head,
        } = head_state
        else {
            core::mem::forget(head_state);
            core::mem::forget(follower_state);
            proc_group_exit_preclaimed_fail_stop();
        };
        let AarchInitialGenerationPairResourceStateV1::PreparedFollower {
            member: second_member,
        } = follower_state
        else {
            core::mem::forget(first_member);
            core::mem::forget(head);
            core::mem::forget(follower_state);
            proc_group_exit_preclaimed_fail_stop();
        };
        let AarchPreparedInitialGenerationPairHeadV1 {
            page_tables,
            runtime_claims,
            composite_reservation,
            mapping_prepared_pair,
            pre_common_rollback,
        } = head;
        let [first_runtime, second_runtime] =
            runtime_claims.materialize_hidden_before_selector_cas_infallible();
        let first_runtime = AarchClosedGateHiddenRuntimeGenerationPairMemberV1 {
            runtime: first_runtime,
            closed_gate,
        };
        let second_runtime = AarchClosedGateHiddenRuntimeGenerationPairMemberV1 {
            runtime: second_runtime,
            closed_gate,
        };
        let (lifecycle, [first_mapping, second_mapping]) =
            mapping_prepared_pair.commit_hidden_infallible();
        let first_custody =
            first_member.into_hidden_runtime_member_infallible(first_runtime, first_mapping);
        let second_custody =
            second_member.into_hidden_runtime_member_infallible(second_runtime, second_mapping);
        let custodies = [first_custody, second_custody];
        let composite =
            AarchHiddenInitialGenerationPairCompositeV1::
                materialize_prepared_before_selector_cas_infallible(
                    composite_reservation,
                    custodies,
                    closed_gate,
                );
        *resources[0].state = Some(AarchInitialGenerationPairResourceStateV1::HiddenHead {
            lifecycle,
            page_tables,
            composite,
            pre_common_rollback,
        });
        *resources[1].state = Some(AarchInitialGenerationPairResourceStateV1::HiddenFollower);
    }

    fn stage_common_auxiliary_with_hidden_mapping_witness_before_selector_cas_infallible<
        ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
    >(
        resources: &[Self; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        auxiliary: &mut crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
            ExtentOwner,
        >,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
    ) {
        if !aarch_initial_generation_pair_resource_shape_is_exact(resources) {
            proc_group_exit_preclaimed_fail_stop();
        }
        let (lifecycle, page_tables, composite) = match (&*resources[0].state, &*resources[1].state)
        {
            (
                Some(AarchInitialGenerationPairResourceStateV1::HiddenHead {
                    lifecycle,
                    page_tables,
                    composite,
                    ..
                }),
                Some(AarchInitialGenerationPairResourceStateV1::HiddenFollower),
            ) => (lifecycle, page_tables, composite),
            _ => proc_group_exit_preclaimed_fail_stop(),
        };
        if resources
            .iter()
            .zip(resources[0].identities)
            .any(|(resource, identity)| {
                page_tables.bootinfo_seal_digest_exact(identity)
                    != Some(resource.bootinfo_seal_digest)
            })
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        page_tables.with_owner_refs_exact(|owners| {
            if owners
                .iter()
                .zip(resources[0].identities)
                .any(|(owner, identity)| {
                    owner.tables().l0_phys != identity.root()
                        || owner.root_generation() != Some(identity.root_generation())
                })
            {
                proc_group_exit_preclaimed_fail_stop();
            }
            composite.with_hidden_mapping_lease_pair_read_witness_infallible(
                lifecycle,
                |witness| {
                    auxiliary
                        .stage_hidden_activation_with_mapping_witness_before_selector_cas_infallible(
                            witness,
                            commit_identity,
                        );
                },
            );
        });
        if !aarch_initial_generation_pair_resource_shape_is_exact(resources) {
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn rollback_pair_before_selector_infallible<
        ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
    >(
        mut resources: [Self; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
            ExtentOwner,
        >,
    ) -> (
        [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    ) {
        if !aarch_initial_generation_pair_resource_shape_is_exact(&resources) {
            core::mem::forget(resources);
            core::mem::forget(auxiliary);
            proc_group_exit_preclaimed_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let (sealed_roots, pre_common_rollback, registrations) = match (head_state, follower_state)
        {
            (
                AarchInitialGenerationPairResourceStateV1::PreparedHead {
                    member: first_member,
                    head,
                },
                AarchInitialGenerationPairResourceStateV1::PreparedFollower {
                    member: second_member,
                },
            ) => {
                let AarchPreparedInitialGenerationPairHeadV1 {
                    page_tables,
                    runtime_claims,
                    composite_reservation,
                    mapping_prepared_pair,
                    pre_common_rollback,
                } = head;
                let registrations =
                    composite_reservation.rollback_before_materialization_infallible();
                drop(runtime_claims);
                drop(mapping_prepared_pair);
                let sealed_roots =
                    page_tables.rollback_with_attached_owners_infallible(|[first, second]| {
                        second_member.rollback_before_materialization_infallible(second);
                        first_member.rollback_before_materialization_infallible(first);
                    });
                (sealed_roots, pre_common_rollback, registrations)
            }
            (
                AarchInitialGenerationPairResourceStateV1::HiddenHead {
                    lifecycle,
                    page_tables,
                    composite,
                    pre_common_rollback,
                },
                AarchInitialGenerationPairResourceStateV1::HiddenFollower,
            ) => {
                let ([first_custody, second_custody], registrations) =
                    composite.rollback_hidden_infallible();
                let second_custody = second_custody.rollback_hidden_mapping_lease_infallible();
                let first_custody = first_custody.rollback_hidden_mapping_lease_infallible();
                drop(lifecycle);
                let sealed_roots =
                    page_tables.rollback_with_attached_owners_infallible(|[first, second]| {
                        second_custody
                            .rollback_architecture_after_lifecycle_release_infallible(second);
                        first_custody
                            .rollback_architecture_after_lifecycle_release_infallible(first);
                    });
                (sealed_roots, pre_common_rollback, registrations)
            }
            (head_state, follower_state) => {
                core::mem::forget(head_state);
                core::mem::forget(follower_state);
                core::mem::forget(resources);
                core::mem::forget(auxiliary);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
        let (owners, storages) = rollback_aarch_sealed_pair_after_common_auxiliary_infallible(
            pre_common_rollback,
            sealed_roots,
            auxiliary,
        );
        let [first_registration, second_registration] = registrations;
        drop(second_registration);
        drop(first_registration);
        for resource in &mut resources {
            *resource.state = Some(AarchInitialGenerationPairResourceStateV1::Terminal);
            resource.armed = false;
        }
        (owners, storages)
    }

    fn retain_runtime_handoff_pair_infallible(
        mut resources: [Self; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        commit_receipt: &crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
        retirement_authorities:
            &crate::proc::unpublished_generation::
                ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    ) -> AarchInitialGenerationRuntimeCustodyPairReservationV1 {
        if !aarch_initial_generation_pair_resource_shape_is_exact(&resources)
            || !commit_receipt.integrity_is_exact()
            || retirement_authorities.identities() != resources[0].identities
        {
            core::mem::forget(resources);
            proc_group_exit_preclaimed_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let (runtime, head_commit, follower_commit) = match (head_state, follower_state) {
            (
                AarchInitialGenerationPairResourceStateV1::VisibleHead {
                    runtime,
                    commit_identity: head_commit,
                },
                AarchInitialGenerationPairResourceStateV1::VisibleFollower {
                    commit_identity: follower_commit,
                },
            ) => (runtime, head_commit, follower_commit),
            (head_state, follower_state) => {
                core::mem::forget(head_state);
                core::mem::forget(follower_state);
                core::mem::forget(resources);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
        if head_commit != follower_commit || head_commit != commit_receipt.commit_identity() {
            core::mem::forget(runtime);
            core::mem::forget(resources);
            proc_group_exit_preclaimed_fail_stop();
        }
        for resource in &mut resources {
            *resource.state = Some(AarchInitialGenerationPairResourceStateV1::Terminal);
            resource.armed = false;
        }
        runtime
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for AarchInitialGenerationPairResourceOwnersV1
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        (self.armed
            && self.identity == identity
            && usize::from(self.ordinal) < AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1
            && self.identities[usize::from(self.ordinal)] == identity
            && self.bootinfo_seal_digest != [0; 32])
            .then_some(self.bootinfo_seal_digest)
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationParticipantResourceCustodyV1<2>
    for AarchInitialGenerationPairResourceOwnersV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        commit_identity: AarchInitialGenerationCommitIdentityPairV1,
    ) {
        if !self.armed
            || self.identity != identity
            || self.identities[usize::from(self.ordinal)] != identity
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        *self.state = Some(match (self.ordinal, state) {
            (
                0,
                AarchInitialGenerationPairResourceStateV1::HiddenHead {
                    lifecycle,
                    page_tables,
                    composite,
                    pre_common_rollback,
                },
            ) => {
                let runtime = page_tables.with_owner_refs_exact(|owners| {
                    composite.enter_visible_retained_ownership_infallible(commit_identity, owners)
                });
                page_tables.commit_after_proc_identity_publication_infallible();
                pre_common_rollback.discard_after_common_cas_infallible();
                drop(lifecycle);
                AarchInitialGenerationPairResourceStateV1::VisibleHead {
                    runtime,
                    commit_identity,
                }
            }
            (1, AarchInitialGenerationPairResourceStateV1::HiddenFollower) => {
                AarchInitialGenerationPairResourceStateV1::VisibleFollower { commit_identity }
            }
            (_, state) => {
                core::mem::forget(state);
                proc_group_exit_preclaimed_fail_stop()
            }
        });
    }
}

impl Drop for AarchInitialGenerationPairResourceOwnersV1 {
    fn drop(&mut self) {
        if self.armed {
            if let Some(state) = self.state.take() {
                core::mem::forget(state);
            }
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

type AarchPreparedInitialGenerationPairCohortV1<ExtentOwner> =
    crate::proc::unpublished_generation::PreparedExecutionGenerationCohortV1<
        AarchInitialGenerationPairResourceOwnersV1,
        crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
            ExtentOwner,
        >,
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1,
    >;

/// Single non-recombinable handoff from the AArch64 construction origin to
/// the exact common-selector suffix.
#[must_use = "the prepared AArch64 pair must enter the exact common-CAS suffix"]
pub(crate) struct PreparedAarchInitialGenerationPairCommitV1<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    identities: AarchInitialGenerationIdentityPairV1,
    cohort: Option<AarchPreparedInitialGenerationPairCohortV1<ExtentOwner>>,
    armed: bool,
}

impl<ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1>
    PreparedAarchInitialGenerationPairCommitV1<ExtentOwner>
{
    fn new_exact(
        identities: AarchInitialGenerationIdentityPairV1,
        cohort: AarchPreparedInitialGenerationPairCohortV1<ExtentOwner>,
    ) -> Self {
        if !aarch_initial_generation_pair_identities_are_exact(identities) {
            core::mem::forget(cohort);
            proc_group_exit_preclaimed_fail_stop();
        }
        Self {
            identities,
            cohort: Some(cohort),
            armed: true,
        }
    }

    /// Returns the immutable prepared-record authority consumed by the
    /// resident reservation. The production entry keeps one opaque handoff;
    /// callers cannot reconstruct this value from the identity pair alone.
    pub(crate) fn identities(
        &self,
    ) -> crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1 {
        let authority = self
            .cohort
            .as_ref()
            .and_then(|cohort| cohort.record_authority_observation_exact())
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if !self.armed || authority.ordered_pair_identities_exact() != Some(self.identities) {
            proc_group_exit_preclaimed_fail_stop();
        }
        authority
    }

    fn authority_observation_exact(
        &self,
    ) -> Option<crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1>
    {
        let authority = self.cohort.as_ref()?.record_authority_observation_exact()?;
        (self.armed && authority.ordered_pair_identities_exact() == Some(self.identities))
            .then_some(authority)
    }

    fn into_cohort_exact(mut self) -> AarchPreparedInitialGenerationPairCohortV1<ExtentOwner> {
        if !self.armed || !aarch_initial_generation_pair_identities_are_exact(self.identities) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let cohort = self
            .cohort
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.armed = false;
        cohort
    }
}

impl<ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1> Drop
    for PreparedAarchInitialGenerationPairCommitV1<ExtentOwner>
{
    fn drop(&mut self) {
        if self.armed || self.cohort.is_some() {
            if let Some(cohort) = self.cohort.take() {
                core::mem::forget(cohort);
            }
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AarchInitialGenerationPairPrepareErrorV1 {
    InvalidInput,
    CapTableClaim,
    EndpointPreparation,
    ArchitectureMapping,
    EndpointComposition,
    EndpointBootGrant,
    BootInfoBridge,
    Registration,
    PageTransfer,
    MappingAttach,
    RuntimeClaim,
    PairPreparation,
    ParticipantStaging,
    CohortPreparation,
}

/// Recoverable pre-CAS AArch64 rejection. Selector authority has already been
/// consumed and is never returned for retry or scalar fallback.
#[must_use = "rejected AArch64 roots and BootInfo allocations remain caller-owned"]
#[allow(
    dead_code,
    reason = "the non-retry rejection aggregate retains both roots and BootInfo allocations until explicit reclaim"
)]
pub(crate) struct AarchInitialGenerationPairPrepareRejectV1 {
    reason: AarchInitialGenerationPairPrepareErrorV1,
    full_pids: [u32; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    owners: [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    storages: [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
}

impl AarchInitialGenerationPairPrepareRejectV1 {
    pub(crate) const fn reason(&self) -> AarchInitialGenerationPairPrepareErrorV1 {
        self.reason
    }

    /// Close every recoverable pre-CAS owner after selector authority has
    /// already been retired.  The move-only page-table and BootInfo owners
    /// intentionally fail-stop on ordinary Drop, so a rejected boot origin
    /// must consume their exact allocator identities explicitly.
    pub(crate) fn reclaim_infallible(self) {
        let Self {
            reason: _,
            full_pids: _,
            owners,
            storages,
        } = self;
        let [first_storage, second_storage] = storages;
        second_storage.reclaim_exact();
        first_storage.reclaim_exact();
        let [first_owner, second_owner] = owners;
        reclaim_unpublished_user_page_tables_or_fail_stop(second_owner);
        reclaim_unpublished_user_page_tables_or_fail_stop(first_owner);
    }

    #[cfg(test)]
    pub(crate) fn into_parts(
        self,
    ) -> (
        AarchInitialGenerationPairPrepareErrorV1,
        [u32; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
        [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
            AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    ) {
        (self.reason, self.full_pids, self.owners, self.storages)
    }
}

fn reject_aarch_initial_generation_pair_prepare_v1(
    reason: AarchInitialGenerationPairPrepareErrorV1,
    full_pids: [u32; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    owners: [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    storages: [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    selector: crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
) -> AarchInitialGenerationPairPrepareRejectV1 {
    drop(selector);
    AarchInitialGenerationPairPrepareRejectV1 {
        reason,
        full_pids,
        owners,
        storages,
    }
}

fn rollback_aarch_pair_memories_before_selector_infallible(
    mut owners: [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    memories: [crate::memory::proc_mem::AarchUnpublishedForkMemoryV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) -> [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
    AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1] {
    let [first_memory, second_memory] = memories;
    let [first_owner, second_owner] = &mut owners;
    second_memory.rollback_before_selector_infallible(second_owner);
    first_memory.rollback_before_selector_infallible(first_owner);
    owners
}

fn rollback_aarch_sealed_pair_after_common_auxiliary_infallible<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    pre_common_rollback:
        crate::arch::aarch64::paging::
            AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    sealed_roots: [crate::arch::aarch64::paging::AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
) -> (
    [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) {
    let (owners, storages, architecture_rollback_complete) =
        pre_common_rollback.rollback_after_common_cas_loss_infallible(sealed_roots);
    auxiliary.rollback_after_known_selector_cas_loss_infallible(architecture_rollback_complete);
    (owners, storages)
}

fn rollback_aarch_pair_after_common_auxiliary_infallible<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    pre_common_rollback:
        crate::arch::aarch64::paging::
            AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    sealed_roots: [crate::arch::aarch64::paging::AarchBootInfoSealedUnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
    memories: [crate::memory::proc_mem::AarchUnpublishedForkMemoryV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) -> (
    [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) {
    let (owners, storages) = rollback_aarch_sealed_pair_after_common_auxiliary_infallible(
        pre_common_rollback,
        sealed_roots,
        auxiliary,
    );
    (
        rollback_aarch_pair_memories_before_selector_infallible(owners, memories),
        storages,
    )
}

fn rollback_aarch_prepared_page_pair_after_common_auxiliary_infallible<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    page_tables:
        crate::arch::aarch64::paging::
            AarchPreparedBootInfoSealedUserPageTablesTransferPairV1,
    memories: [crate::memory::proc_mem::AarchUnpublishedForkMemoryV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    pre_common_rollback:
        crate::arch::aarch64::paging::
            AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
) -> (
    [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) {
    let [first_memory, second_memory] = memories;
    let sealed_roots =
        page_tables.rollback_with_attached_owners_infallible(|[first_owner, second_owner]| {
            second_memory.rollback_before_selector_infallible(second_owner);
            first_memory.rollback_before_selector_infallible(first_owner);
        });
    rollback_aarch_sealed_pair_after_common_auxiliary_infallible(
        pre_common_rollback,
        sealed_roots,
        auxiliary,
    )
}

fn rollback_aarch_unstaged_pair_members_after_common_auxiliary_infallible<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    page_tables:
        crate::arch::aarch64::paging::
            AarchPreparedBootInfoSealedUserPageTablesTransferPairV1,
    members: [AarchPreparedInitialGenerationPairMemberV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    pre_common_rollback:
        crate::arch::aarch64::paging::
            AarchProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
        ExtentOwner,
    >,
) -> (
    [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
) {
    let [first_member, second_member] = members;
    let sealed_roots =
        page_tables.rollback_with_attached_owners_infallible(|[first_owner, second_owner]| {
            second_member.rollback_before_materialization_infallible(second_owner);
            first_member.rollback_before_materialization_infallible(first_owner);
        });
    rollback_aarch_sealed_pair_after_common_auxiliary_infallible(
        pre_common_rollback,
        sealed_roots,
        auxiliary,
    )
}

/// Initial process registrations acquired before ELF or BootInfo embeds a PID.
/// These are the same hidden Proc/address/creation owners consumed by the pair;
/// no scalar publication or second exact-PID registration is permitted.
#[must_use = "initial process heads must enter their pair or abort their reservations"]
pub(crate) struct AarchInitialGenerationPairProcessHeadsV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    registrations: [Option<ProcTableRegistrationReservationV1<'static>>; 2],
}

impl AarchInitialGenerationPairProcessHeadsV1 {
    pub(crate) fn identities(&self) -> AarchInitialGenerationIdentityPairV1 {
        self.identities
    }

    pub(crate) fn full_pids(&self) -> [u32; 2] {
        self.identities.map(|identity| identity.full_pid())
    }

    pub(crate) fn boot_member_for_resource_endowment_exact(
        &self,
    ) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
        (self.reservations_are_exact()
            && aarch_initial_generation_pair_identities_are_exact(self.identities)
            && is_reserved_pid(self.identities[1].full_pid())
            && abi::proc::is_dynamic_pid_v1(self.identities[0].full_pid()))
        .then_some(self.identities[1])
    }

    fn reservations_are_exact(&self) -> bool {
        let mut entries = [ProcEntry::new(); 2];
        for ordinal in 0..2 {
            let Some(registration) = self.registrations[ordinal].as_ref() else {
                return false;
            };
            let identity = self.identities[ordinal];
            if registration.finalized
                || !core::ptr::eq(registration.table, &PROC_TABLE)
                || registration.pid() != identity.full_pid()
                || registration.entry().cr3_phys != identity.root()
                || registration.entry().creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
                || registration.unpublished_user_tables.is_some()
                || registration.execution_creation_admission.is_none()
                || !registration
                    .planned_address_identity()
                    .is_some_and(|planned| {
                        planned.pid == identity.full_pid()
                            && planned.root == identity.root()
                            && planned.address_revision != 0
                    })
            {
                return false;
            }
            entries[ordinal] = registration.entry();
        }
        let table = PROC_TABLE.lock();
        aarch_hidden_proc_slot_pair_can_stage_exact(&table, self.identities, entries)
    }

    fn bind_loaded_entries_exact(
        &mut self,
        entries: AarchInitialGenerationProcEntryPairV1,
    ) -> bool {
        if !self.reservations_are_exact()
            || self
                .registrations
                .iter()
                .zip(entries)
                .any(|(registration, entry)| {
                    !registration.as_ref().is_some_and(|registration| {
                        registration_core::initial_entry_completion_is_exact(
                            registration.entry(),
                            entry,
                        )
                    })
                })
        {
            return false;
        }
        for (registration, entry) in self.registrations.iter_mut().zip(entries) {
            registration
                .as_mut()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .replace_initial_creating_entry(entry)
                .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
        }
        true
    }

    fn into_registrations(mut self) -> [ProcTableRegistrationReservationV1<'static>; 2] {
        if !self.reservations_are_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        core::array::from_fn(|ordinal| {
            self.registrations[ordinal]
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
        })
    }
}

impl Drop for AarchInitialGenerationPairProcessHeadsV1 {
    fn drop(&mut self) {
        // Acquisition is peer, then boot. Release the exact owners in reverse.
        for ordinal in (0..2).rev() {
            drop(self.registrations[ordinal].take());
        }
    }
}

pub(crate) fn reserve_aarch_initial_pair_process_heads_exact_v1(
    boot_pid: u32,
    peer_root: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    boot_root: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<AarchInitialGenerationPairProcessHeadsV1, ProcError> {
    if !abi::proc::exact_pid_identity_is_valid_v1(boot_pid)
        || !is_reserved_pid(boot_pid)
        || peer_root.tables().l0_phys == boot_root.tables().l0_phys
        || peer_root.root_generation().is_none()
        || boot_root.root_generation().is_none()
    {
        return Err(ProcError::InvalidPid);
    }
    let entry_for = |owner: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1| {
        let tables = owner.tables();
        ProcEntry {
            cr3_phys: tables.l0_phys,
            l2_low_phys: tables.l2_low_phys,
            l2_userhi_phys: tables.l2_userhi_phys,
            l2_userhi13_phys: tables.l2_userhi13_phys,
            l2_private_phys: tables.l2_private_phys,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            creation_root: tables.l0_phys,
            ..ProcEntry::new()
        }
    };
    let peer = reserve_proc_table_alloc_registration_with_entry(&PROC_TABLE, entry_for(peer_root))?;
    let boot = reserve_proc_table_registration(&PROC_TABLE, boot_pid, entry_for(boot_root))?;
    let roots = [peer_root, boot_root];
    let registrations = [peer, boot];
    let identities = core::array::from_fn(|ordinal| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            registrations[ordinal].pid(),
            roots[ordinal].tables().l0_phys,
            roots[ordinal]
                .root_generation()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
            u64::from(registrations[ordinal].pid()),
        )
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
    });
    let heads = AarchInitialGenerationPairProcessHeadsV1 {
        identities,
        registrations: registrations.map(Some),
    };
    if !heads.reservations_are_exact() {
        return Err(ProcError::Busy);
    }
    Ok(heads)
}

fn aarch_initial_generation_pair_origin_preflight_exact_v1(
    heads: &AarchInitialGenerationPairProcessHeadsV1,
    owners: &[crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
         AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    memories: &[crate::memory::proc_mem::AarchUnpublishedForkMemoryV1;
         AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    entries: AarchInitialGenerationProcEntryPairV1,
) -> Option<AarchInitialGenerationIdentityPairV1> {
    let full_pids = heads.full_pids();
    let identities = core::array::from_fn(|ordinal| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            full_pids[ordinal],
            owners[ordinal].tables().l0_phys,
            owners[ordinal].root_generation()?,
            u64::from(full_pids[ordinal]),
        )
    });
    let [Some(first), Some(second)] = identities else {
        return None;
    };
    let identities = [first, second];
    let pids_are_exact = heads.identities == identities
        && heads.reservations_are_exact()
        && abi::proc::is_dynamic_pid_v1(full_pids[0])
        && is_reserved_pid(full_pids[1]);
    let owners_are_exact = owners[0].tables().l0_phys != owners[1].tables().l0_phys
        && owners.iter().enumerate().all(|(ordinal, owner)| {
            let tables = owner.tables();
            let entry = entries[ordinal];
            owner.root_generation() == Some(identities[ordinal].root_generation())
                && entry.cr3_phys == tables.l0_phys
                && entry.l2_low_phys == tables.l2_low_phys
                && entry.l2_userhi_phys == tables.l2_userhi_phys
                && entry.l2_userhi13_phys == tables.l2_userhi13_phys
                && entry.l2_private_phys == tables.l2_private_phys
                && entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
                && (entry.creation_root == 0 || entry.creation_root == tables.l0_phys)
                && mapping_lease_identity(entry).is_some()
        });
    let memories_are_exact = memories.iter().zip(identities).all(|(memory, identity)| {
        memory.identity() == identity && memory.revalidate_prepared_exact()
    });
    (pids_are_exact
        && owners_are_exact
        && memories_are_exact
        && aarch_initial_generation_pair_identities_are_exact(identities))
    .then_some(identities)
}

fn rollback_empty_aarch_generation_reservation_infallible(
    reservation: crate::proc::unpublished_generation::UnpublishedProcessGenerationV1<()>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) {
    let prepared = reservation
        .prepare_rollback_before_cas(identity)
        .unwrap_or_else(|(_, reservation)| {
            core::mem::forget(reservation);
            proc_group_exit_preclaimed_fail_stop()
        });
    let _receipt = prepared.finish_fully_rolled_back(|resources, receipt_identity| {
        if resources.is_some() || receipt_identity != identity {
            proc_group_exit_preclaimed_fail_stop();
        }
        crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
            receipt_identity,
            0,
            true,
        )
    });
}

/// Production-connected AArch64 exact-N=2 construction origin.
///
/// It consumes one typed selector, one exact pair of roots and memories, the
/// generic CapTable pair, the common endpoint auxiliary, and every AArch64
/// Proc/runtime owner. No ABI activation, feature bit, retry, legacy route, or
/// 2 MiB mapping downgrade is introduced here.
pub(crate) fn prepare_aarch_initial_generation_pair_commit_exact_v1<
    AllocationOwner: crate::protected_endpoint::ProtectedEndpointContiguousAllocationCustodyV1,
>(
    mut heads: AarchInitialGenerationPairProcessHeadsV1,
    spawn_endpoint_identity: Option<
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    >,
    mut owners: [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    storages: [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    memories: [crate::memory::proc_mem::AarchUnpublishedForkMemoryV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    entries: AarchInitialGenerationProcEntryPairV1,
    endpoint_plan: crate::protected_endpoint::ProtectedEndpointPlanV1,
    endpoint_allocations: [AllocationOwner; 4],
    bootinfo_layout: crate::protected_endpoint::ProtectedEndpointBootInfoGrantLayoutShapeV1,
    content_lens: [usize; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    selector: crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
) -> Result<
    PreparedAarchInitialGenerationPairCommitV1<
        crate::protected_endpoint::ProtectedEndpointExtentOwnerV1<AllocationOwner>,
    >,
    AarchInitialGenerationPairPrepareRejectV1,
> {
    let full_pids = heads.full_pids();
    let Some(identities) = aarch_initial_generation_pair_origin_preflight_exact_v1(
        &heads, &owners, &memories, entries,
    ) else {
        drop(endpoint_allocations);
        let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
        return Err(reject_aarch_initial_generation_pair_prepare_v1(
            AarchInitialGenerationPairPrepareErrorV1::InvalidInput,
            full_pids,
            owners,
            storages,
            selector,
        ));
    };
    if spawn_endpoint_identity.is_some_and(|identity| !identities.contains(&identity)) {
        drop(endpoint_allocations);
        let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
        return Err(reject_aarch_initial_generation_pair_prepare_v1(
            AarchInitialGenerationPairPrepareErrorV1::InvalidInput,
            full_pids,
            owners,
            storages,
            selector,
        ));
    }
    if !heads.bind_loaded_entries_exact(entries) {
        drop(endpoint_allocations);
        let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
        return Err(reject_aarch_initial_generation_pair_prepare_v1(
            AarchInitialGenerationPairPrepareErrorV1::Registration,
            full_pids,
            owners,
            storages,
            selector,
        ));
    }
    let mut spawn_endpoint_members =
        core::array::from_fn(|_| AarchInitialSpawnEndpointMemberV1::unassigned());
    if let Some(identity) = spawn_endpoint_identity {
        let ordinal = identities
            .iter()
            .position(|member| *member == identity)
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        match AarchInitialSpawnEndpointMemberV1::prepare_exact(&crate::RES_TABLE, identity) {
            Ok(claim) => spawn_endpoint_members[ordinal] = claim,
            Err(()) => {
                drop(endpoint_allocations);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::Registration,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        }
    }
    let cap_claims =
        match crate::cap::table::claim_unpublished_generation_owner_pair_exact(identities) {
            Some(claims) => claims,
            None => {
                drop(endpoint_allocations);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::CapTableClaim,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let [producer_binding, consumer_binding] =
        match crate::cap::table::bind_unpublished_generation_claim_pair_exact(
            &cap_claims,
            identities,
        ) {
            Ok(bindings) => bindings,
            Err(_) => {
                drop(cap_claims);
                drop(endpoint_allocations);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::CapTableClaim,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let architecture_preparation =
        match crate::protected_endpoint::
            prepare_protected_endpoint_architecture_input_from_bindings_exact(
                producer_binding,
                consumer_binding,
                endpoint_plan,
                endpoint_allocations,
            ) {
            Ok(preparation) => preparation,
            Err(_) => {
                drop(cap_claims);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::EndpointPreparation,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let mapping_specs = architecture_preparation.mapping_specs();
    let [first_owner, second_owner] = &mut owners;
    let first_journal = match crate::arch::aarch64::paging::
        prepare_aarch_protected_endpoint_unpublished_mapping_journal_v1(
            first_owner,
            identities[0],
            mapping_specs[0],
        ) {
        Ok(journal) => journal,
        Err(_) => {
            drop(architecture_preparation);
            drop(cap_claims);
            let owners =
                rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let second_journal = match crate::arch::aarch64::paging::
        prepare_aarch_protected_endpoint_unpublished_mapping_journal_v1(
            second_owner,
            identities[1],
            mapping_specs[1],
        ) {
        Ok(journal) => journal,
        Err(_) => {
            drop(first_journal);
            drop(architecture_preparation);
            drop(cap_claims);
            let owners =
                rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let first_effect =
        match crate::memory::mapping_lease::bind_protected_endpoint_mapping_effect_owner(
            first_journal,
        ) {
            Ok(effect) => effect,
            Err((_error, journal)) => {
                drop(second_journal);
                drop(journal);
                drop(architecture_preparation);
                drop(cap_claims);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let second_effect =
        match crate::memory::mapping_lease::bind_protected_endpoint_mapping_effect_owner(
            second_journal,
        ) {
            Ok(effect) => effect,
            Err((_error, journal)) => {
                drop(journal);
                drop(first_effect);
                drop(architecture_preparation);
                drop(cap_claims);
                let owners =
                    rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let endpoint = match crate::protected_endpoint::compose_protected_endpoint_hidden(
        architecture_preparation,
        [first_effect, second_effect],
    ) {
        Ok(endpoint) => endpoint,
        Err(_) => {
            drop(cap_claims);
            let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::EndpointComposition,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let cap_pair = match crate::cap::table::bind_cohort_generation_claim_owner_pair_exact(
        cap_claims, identities,
    ) {
        Ok(pair) => pair.finish_hidden_staging_infallible(),
        Err(cap_claims) => {
            drop(endpoint);
            drop(cap_claims);
            let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::CapTableClaim,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let endpoint = match crate::protected_endpoint::prepare_protected_endpoint_bootinfo_pair_exact(
        endpoint,
        bootinfo_layout,
    ) {
        Ok(endpoint) => endpoint,
        Err(endpoint) => {
            drop(endpoint);
            cap_pair.rollback_before_selector_cas_infallible();
            let owners = rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::EndpointBootGrant,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let bridge = match crate::arch::aarch64::paging::
        prepare_aarch_protected_endpoint_bootinfo_pair_pre_common_cas_handoff_exact_v1(
            endpoint,
            owners,
            storages,
            content_lens,
        ) {
        Ok(bridge) => bridge,
        Err((_error, owners, storages)) => {
            cap_pair.rollback_before_selector_cas_infallible();
            let owners =
                rollback_aarch_pair_memories_before_selector_infallible(owners, memories);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::BootInfoBridge,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let (endpoint, sealed_roots, pre_common_rollback) =
        bridge.into_pre_common_cas_parts_infallible();
    let mut auxiliary =
        match crate::protected_endpoint::bind_protected_endpoint_common_pair_auxiliary_exact(
            endpoint, cap_pair,
        ) {
            Ok(auxiliary) => auxiliary,
            Err((endpoint, cap_pair)) => {
                core::mem::forget(endpoint);
                core::mem::forget(cap_pair);
                core::mem::forget(sealed_roots);
                core::mem::forget(pre_common_rollback);
                core::mem::forget(memories);
                core::mem::forget(selector);
                proc_group_exit_preclaimed_fail_stop()
            }
        };
    let [mut first_registration, mut second_registration] = heads.into_registrations();
    let (first_address, first_creation) =
        match first_registration.bind_registration_cohort_exact(identities[0]) {
            Ok(custodies) => custodies,
            Err(_) => {
                let (owners, storages) = rollback_aarch_pair_after_common_auxiliary_infallible(
                    pre_common_rollback,
                    sealed_roots,
                    auxiliary,
                    memories,
                );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::Registration,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let (second_address, second_creation) =
        match second_registration.bind_registration_cohort_exact(identities[1]) {
            Ok(custodies) => custodies,
            Err(_) => {
                drop(first_creation);
                drop(first_address);
                let (owners, storages) = rollback_aarch_pair_after_common_auxiliary_infallible(
                    pre_common_rollback,
                    sealed_roots,
                    auxiliary,
                    memories,
                );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::Registration,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let planned_addresses = [
        first_address.planned_identity(),
        second_address.planned_identity(),
    ];
    let page_tables =
        match crate::arch::aarch64::paging::
            prepare_aarch_bootinfo_sealed_user_page_tables_transfer_pair_exact_v1(
                sealed_roots,
                identities,
                planned_addresses,
            ) {
            Ok(page_tables) => page_tables,
            Err(sealed_roots) => {
                drop(second_creation);
                drop(second_address);
                drop(first_creation);
                drop(first_address);
                let (owners, storages) =
                    rollback_aarch_pair_after_common_auxiliary_infallible(
                        pre_common_rollback,
                        sealed_roots,
                        auxiliary,
                        memories,
                    );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::PageTransfer,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
    let mapping_identities = entries.map(|entry| {
        mapping_lease_identity(entry).unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
    });
    let mapping_prepared_pair =
        match crate::memory::mapping_lease::
            prepare_retained_lifecycle_unpublished_pid_attach_pair_exact(
            lifecycle,
            identities,
            mapping_identities,
        ) {
            Ok(pair) => pair,
            Err(_) => {
                drop(second_creation);
                drop(second_address);
                drop(first_creation);
                drop(first_address);
                let (owners, storages) =
                    rollback_aarch_prepared_page_pair_after_common_auxiliary_infallible(
                        page_tables,
                        memories,
                        pre_common_rollback,
                        auxiliary,
                    );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::MappingAttach,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let preparation_observed = mapping_prepared_pair
        .with_read_witness_exact(identities, |witness| {
            auxiliary.stage_prepared_pair_observation_with_mapping_witness_exact(witness)
        });
    if preparation_observed != Some(true) {
        drop(mapping_prepared_pair);
        drop(second_creation);
        drop(second_address);
        drop(first_creation);
        drop(first_address);
        let (owners, storages) =
            rollback_aarch_prepared_page_pair_after_common_auxiliary_infallible(
                page_tables,
                memories,
                pre_common_rollback,
                auxiliary,
            );
        drop(spawn_endpoint_members);
        drop(second_registration);
        drop(first_registration);
        return Err(reject_aarch_initial_generation_pair_prepare_v1(
            AarchInitialGenerationPairPrepareErrorV1::MappingAttach,
            full_pids,
            owners,
            storages,
            selector,
        ));
    }
    let mapping_incarnations = mapping_prepared_pair.address_space_incarnations();
    let first_gate =
        match crate::sched::prepare_unpublished_execution_user_access_root_registration_exact(
            identities[0],
            mapping_incarnations[0],
        ) {
            Ok(gate) => gate,
            Err(()) => {
                drop(mapping_prepared_pair);
                drop(second_creation);
                drop(second_address);
                drop(first_creation);
                drop(first_address);
                let (owners, storages) =
                    rollback_aarch_prepared_page_pair_after_common_auxiliary_infallible(
                        page_tables,
                        memories,
                        pre_common_rollback,
                        auxiliary,
                    );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::MappingAttach,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let second_gate =
        match crate::sched::prepare_unpublished_execution_user_access_root_registration_exact(
            identities[1],
            mapping_incarnations[1],
        ) {
            Ok(gate) => gate,
            Err(()) => {
                drop(first_gate);
                drop(mapping_prepared_pair);
                drop(second_creation);
                drop(second_address);
                drop(first_creation);
                drop(first_address);
                let (owners, storages) =
                    rollback_aarch_prepared_page_pair_after_common_auxiliary_infallible(
                        page_tables,
                        memories,
                        pre_common_rollback,
                        auxiliary,
                    );
                drop(spawn_endpoint_members);
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::MappingAttach,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let [first_spawn_endpoint, second_spawn_endpoint] = spawn_endpoint_members;
    let [first_memory, second_memory] = memories;
    let members = [
        AarchPreparedInitialGenerationPairMemberV1 {
            spawn_endpoint: first_spawn_endpoint,
            identity: identities[0],
            memory: first_memory,
            address_identity: first_address,
            creation_admission: first_creation,
            mapping_incarnation: mapping_incarnations[0],
            execution_user_access: first_gate,
            creation_phase: entries[0].creation_phase,
        },
        AarchPreparedInitialGenerationPairMemberV1 {
            spawn_endpoint: second_spawn_endpoint,
            identity: identities[1],
            memory: second_memory,
            address_identity: second_address,
            creation_admission: second_creation,
            mapping_incarnation: mapping_incarnations[1],
            execution_user_access: second_gate,
            creation_phase: entries[1].creation_phase,
        },
    ];
    let runtime_claims =
        match AarchUnpublishedRuntimeGenerationPairClaimsV1::try_new_exact(identities) {
            Some(claims) => claims,
            None => {
                drop(mapping_prepared_pair);
                let (owners, storages) =
                    rollback_aarch_unstaged_pair_members_after_common_auxiliary_infallible(
                        page_tables,
                        members,
                        pre_common_rollback,
                        auxiliary,
                    );
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::RuntimeClaim,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let registrations = [first_registration, second_registration];
    let composite_reservation =
        match AarchPreparedInitialGenerationPairCompositeReservationV1::try_new_exact(
            identities,
            entries,
            registrations,
        ) {
            Ok(reservation) => reservation,
            Err([first_registration, second_registration]) => {
                drop(runtime_claims);
                drop(mapping_prepared_pair);
                let (owners, storages) =
                    rollback_aarch_unstaged_pair_members_after_common_auxiliary_infallible(
                        page_tables,
                        members,
                        pre_common_rollback,
                        auxiliary,
                    );
                drop(second_registration);
                drop(first_registration);
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::PairPreparation,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let head = AarchPreparedInitialGenerationPairHeadV1 {
        page_tables,
        runtime_claims,
        composite_reservation,
        mapping_prepared_pair,
        pre_common_rollback,
    };
    let resources = match AarchInitialGenerationPairResourceOwnersV1::prepared_pair_exact(
        identities, members, head,
    ) {
        Ok(resources) => resources,
        Err((members, head)) => {
            let AarchPreparedInitialGenerationPairHeadV1 {
                page_tables,
                runtime_claims,
                composite_reservation,
                mapping_prepared_pair,
                pre_common_rollback,
            } = head;
            let [first_registration, second_registration] =
                composite_reservation.rollback_before_materialization_infallible();
            drop(runtime_claims);
            drop(mapping_prepared_pair);
            let (owners, storages) =
                rollback_aarch_unstaged_pair_members_after_common_auxiliary_infallible(
                    page_tables,
                    members,
                    pre_common_rollback,
                    auxiliary,
                );
            drop(second_registration);
            drop(first_registration);
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::PairPreparation,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let reservations = identities
        .map(crate::proc::unpublished_generation::UnpublishedProcessGenerationV1::reserve);
    let [first_reservation, second_reservation] = reservations;
    let [first_resource, second_resource] = resources;
    let first_staged =
        match first_reservation.stage_exact_resources::<2, _>(identities[0], first_resource) {
            Ok(staged) => staged,
            Err((_error, first_reservation, first_resource)) => {
                let (owners, storages) =
                    AarchInitialGenerationPairResourceOwnersV1::
                        rollback_pair_before_selector_infallible(
                            [first_resource, second_resource],
                            auxiliary,
                        );
                rollback_empty_aarch_generation_reservation_infallible(
                    second_reservation,
                    identities[1],
                );
                rollback_empty_aarch_generation_reservation_infallible(
                    first_reservation,
                    identities[0],
                );
                return Err(reject_aarch_initial_generation_pair_prepare_v1(
                    AarchInitialGenerationPairPrepareErrorV1::ParticipantStaging,
                    full_pids,
                    owners,
                    storages,
                    selector,
                ));
            }
        };
    let second_staged = match second_reservation
        .stage_exact_resources::<2, _>(identities[1], second_resource)
    {
        Ok(staged) => staged,
        Err((_error, second_reservation, second_resource)) => {
            let prepared = match first_staged.prepare_rollback_before_cas(identities[0]) {
                Ok(prepared) => prepared,
                Err((_, staged)) => {
                    core::mem::forget(staged);
                    core::mem::forget(second_reservation);
                    core::mem::forget(second_resource);
                    core::mem::forget(auxiliary);
                    proc_group_exit_preclaimed_fail_stop()
                }
            };
            let mut restored = None;
            let _receipt = prepared.finish_fully_rolled_back(|first_resource, receipt_identity| {
                let first_resource =
                    first_resource.unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
                let pair =
                            AarchInitialGenerationPairResourceOwnersV1::
                                rollback_pair_before_selector_infallible(
                                    [first_resource, second_resource],
                                    auxiliary,
                                );
                restored = Some(pair);
                crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                    receipt_identity,
                    5,
                    true,
                )
            });
            rollback_empty_aarch_generation_reservation_infallible(
                second_reservation,
                identities[1],
            );
            let (owners, storages) =
                restored.unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::ParticipantStaging,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    let participants = [first_staged, second_staged];
    let cohort = match crate::proc::unpublished_generation::prepare_generation_cohort_commit_exact(
        participants,
        identities,
        auxiliary,
        selector,
    ) {
        Ok(cohort) => cohort,
        Err((_error, participants, auxiliary, selector)) => {
            let prepared = match crate::proc::unpublished_generation::
                prepare_execution_generation_participant_pair_rollback_exact(
                    participants,
                    identities,
                ) {
                Ok(prepared) => prepared,
                Err((_, participants)) => {
                    core::mem::forget(participants);
                    core::mem::forget(auxiliary);
                    core::mem::forget(selector);
                    proc_group_exit_preclaimed_fail_stop()
                }
            };
            let (_receipts, (owners, storages)) =
                prepared.finish_pair_fully_rolled_back(|resources, rollback_identities| {
                    let pair =
                        AarchInitialGenerationPairResourceOwnersV1::
                            rollback_pair_before_selector_infallible(resources, auxiliary);
                    (
                        rollback_identities.map(|identity| {
                            crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                                identity, 5, true,
                            )
                        }),
                        pair,
                    )
                });
            return Err(reject_aarch_initial_generation_pair_prepare_v1(
                AarchInitialGenerationPairPrepareErrorV1::CohortPreparation,
                full_pids,
                owners,
                storages,
                selector,
            ));
        }
    };
    Ok(PreparedAarchInitialGenerationPairCommitV1::new_exact(
        identities, cohort,
    ))
}

/// Recovered AArch64 pair after one known common-selector CAS loss.
#[must_use = "both recovered roots and BootInfo allocations must remain together"]
#[allow(
    dead_code,
    reason = "a known selector-CAS loss retains both roots, BootInfo allocations, and the rollback receipt as one non-retry terminal"
)]
pub(crate) struct AarchRolledBackInitialGenerationPairV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    owners: [crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    storages: [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    cohort_rollback:
        crate::proc::unpublished_generation::FullyRolledBackExecutionGenerationCohortV1<2>,
}

type AarchInitialGenerationPairArchitectureOwnerV1 =
    crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1;
type AarchInitialGenerationPairExtentOwnerV1 =
    crate::protected_endpoint::ProtectedEndpointExtentOwnerV1<
        crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1,
    >;
type AarchInitialGenerationPairAuxiliaryV1 =
    crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        AarchInitialGenerationPairArchitectureOwnerV1,
        AarchInitialGenerationPairExtentOwnerV1,
    >;

const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1: u32 = 56;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1: u64 =
    (1u64 << AARCH_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1) - 1;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_EMPTY_V1: u8 = 0;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1: u8 = 1;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1: u8 = 2;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_INSTALLING_V1: u8 = 3;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1: u8 = 4;
const AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1: u8 = 7;

fn aarch_initial_generation_pair_resident_word_v1(phase: u8, nonce: u64) -> u64 {
    if phase == AARCH_INITIAL_GENERATION_PAIR_RESIDENT_EMPTY_V1
        || phase > AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1
        || nonce == 0
        || nonce > AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1
    {
        proc_group_exit_preclaimed_fail_stop();
    }
    (u64::from(phase) << AARCH_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1) | nonce
}

const fn aarch_initial_generation_pair_resident_phase_v1(word: u64) -> u8 {
    (word >> AARCH_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1) as u8
}

const fn aarch_initial_generation_pair_resident_nonce_v1(word: u64) -> u64 {
    word & AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1
}

/// Return the one online logical core whose registered physical MPIDR is the
/// current CPU. The fallback clamp inside `current_core_id()` is never enough
/// to mint or recover this non-Send resident authority.
fn aarch_initial_generation_pair_current_origin_exact_v1() -> Option<(usize, u64)> {
    let current_mpidr = crate::arch::aarch64::cpu::current_mpidr();
    let (online, _topology_generation) = crate::arch::aarch64::cpu::online_cpu_topology_snapshot();
    let mut exact_core = None;
    for core in 0..crate::arch::aarch64::cpu::MAX_CORE {
        if online & (1u64 << core) != 0
            && crate::arch::aarch64::cpu::core_mpidr(core) == Some(current_mpidr)
        {
            if exact_core.replace(core).is_some() {
                return None;
            }
        }
    }
    let exact_core = exact_core?;
    (crate::arch::aarch64::cpu::current_core_id() == exact_core)
        .then_some((exact_core, current_mpidr))
}

#[must_use = "resident common auxiliary must be claimed by the exact pair release"]
struct AarchInitialGenerationPairResidentOwnerV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
    member_markers:
        Option<crate::sched::execution_retirement::ProductionExecutionPairResidentMemberMarkersV1>,
    auxiliary: Option<AarchInitialGenerationPairAuxiliaryV1>,
    origin_core: usize,
    origin_mpidr: u64,
    nonce: u64,
    armed: bool,
}

impl AarchInitialGenerationPairResidentOwnerV1 {
    fn resident_exact(&self) -> bool {
        self.armed
            && self.origin_core < crate::arch::aarch64::cpu::MAX_CORE
            && self.nonce != 0
            && aarch_initial_generation_pair_identities_are_exact(self.identities)
            && self.authority.ordered_pair_identities_exact() == Some(self.identities)
            && self.authority.commit_epoch() != 0
            && self.authority.record_digest() != [0; 32]
            && self
                .member_markers
                .as_ref()
                .is_some_and(|markers| markers.retained_exact(self.identities, self.nonce))
            && self
                .auxiliary
                .as_ref()
                .is_some_and(|auxiliary| auxiliary.visible_retained_pair_exact(self.identities))
    }
}

impl Drop for AarchInitialGenerationPairResidentOwnerV1 {
    fn drop(&mut self) {
        if self.armed || self.auxiliary.is_some() || self.member_markers.is_some() {
            if let Some(markers) = self.member_markers.take() {
                core::mem::forget(markers);
            }
            if let Some(auxiliary) = self.auxiliary.take() {
                core::mem::forget(auxiliary);
            }
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AarchInitialGenerationPairResidentRecordBindingV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    commit_epoch: u64,
    record_digest_words: [u64; 4],
}

fn aarch_initial_generation_pair_record_digest_words_v1(digest: [u8; 32]) -> [u64; 4] {
    [
        u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]),
        u64::from_le_bytes([
            digest[8], digest[9], digest[10], digest[11], digest[12], digest[13], digest[14],
            digest[15],
        ]),
        u64::from_le_bytes([
            digest[16], digest[17], digest[18], digest[19], digest[20], digest[21], digest[22],
            digest[23],
        ]),
        u64::from_le_bytes([
            digest[24], digest[25], digest[26], digest[27], digest[28], digest[29], digest[30],
            digest[31],
        ]),
    ]
}

impl AarchInitialGenerationPairResidentRecordBindingV1 {
    fn from_authority_exact(
        authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
    ) -> Option<Self> {
        let identities = authority.ordered_pair_identities_exact()?;
        (authority.commit_epoch() != 0 && authority.record_digest() != [0; 32]).then_some(Self {
            identities,
            commit_epoch: authority.commit_epoch(),
            record_digest_words: aarch_initial_generation_pair_record_digest_words_v1(
                authority.record_digest(),
            ),
        })
    }
}

/// Immutable-for-one-resident-generation atomic projection of one exact pair
/// member.  Readers never touch the move-only resident owner cell: the state
/// word publishes these fields and its nonce fences every later slot reuse.
struct AarchInitialGenerationPairResidentIdentityBindingV1 {
    full_pid: AtomicU32,
    root: AtomicU64,
    root_generation: AtomicU64,
}

impl AarchInitialGenerationPairResidentIdentityBindingV1 {
    const fn new() -> Self {
        Self {
            full_pid: AtomicU32::new(0),
            root: AtomicU64::new(0),
            root_generation: AtomicU64::new(0),
        }
    }

    fn write_reserved_infallible(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        if crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            identity.cap_table_owner_generation(),
        ) != Some(identity)
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        self.full_pid.store(identity.full_pid(), Ordering::Relaxed);
        self.root.store(identity.root(), Ordering::Relaxed);
        self.root_generation
            .store(identity.root_generation(), Ordering::Relaxed);
    }

    fn load_exact(
        &self,
    ) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
        let full_pid = self.full_pid.load(Ordering::Relaxed);
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            full_pid,
            self.root.load(Ordering::Relaxed),
            self.root_generation.load(Ordering::Relaxed),
            u64::from(full_pid),
        )
    }

    fn clear_exclusive_infallible(&self) {
        self.full_pid.store(0, Ordering::Relaxed);
        self.root.store(0, Ordering::Relaxed);
        self.root_generation.store(0, Ordering::Relaxed);
    }
}

struct AarchInitialGenerationPairResidentSlotV1 {
    state: AtomicU64,
    binding: [AarchInitialGenerationPairResidentIdentityBindingV1;
        AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    commit_epoch: AtomicU64,
    record_digest_words: [AtomicU64; 4],
    owner: crate::sync::Mutex<Option<AarchInitialGenerationPairResidentOwnerV1>>,
}

impl AarchInitialGenerationPairResidentSlotV1 {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
            binding: [const { AarchInitialGenerationPairResidentIdentityBindingV1::new() };
                AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
            commit_epoch: AtomicU64::new(0),
            record_digest_words: [const { AtomicU64::new(0) }; 4],
            owner: crate::sync::Mutex::new(None),
        }
    }

    /// Copies the immutable atomic binding between two observations of the
    /// same exact state+nonce word.  A mismatch is closed, never retried or
    /// interpreted as an unrelated scalar generation.
    fn binding_for_stable_state_exact(
        &self,
        state_word: u64,
    ) -> Option<AarchInitialGenerationPairResidentRecordBindingV1> {
        if state_word == 0 || aarch_initial_generation_pair_resident_nonce_v1(state_word) == 0 {
            return None;
        }
        let identities = [self.binding[0].load_exact()?, self.binding[1].load_exact()?];
        let binding = AarchInitialGenerationPairResidentRecordBindingV1 {
            identities,
            commit_epoch: self.commit_epoch.load(Ordering::Relaxed),
            record_digest_words: [
                self.record_digest_words[0].load(Ordering::Relaxed),
                self.record_digest_words[1].load(Ordering::Relaxed),
                self.record_digest_words[2].load(Ordering::Relaxed),
                self.record_digest_words[3].load(Ordering::Relaxed),
            ],
        };
        (aarch_initial_generation_pair_identities_are_exact(binding.identities)
            && binding.commit_epoch != 0
            && binding.record_digest_words != [0; 4]
            && self.state.load(Ordering::Acquire) == state_word)
            .then_some(binding)
    }

    /// Clears immutable metadata only while the caller owns the exact
    /// non-ACTIVE state. The final state-to-EMPTY Release remains the sole slot
    /// reuse publication.
    fn clear_binding_before_empty_infallible(
        &self,
        state_word: u64,
        expected: AarchInitialGenerationPairResidentRecordBindingV1,
    ) {
        if self.binding_for_stable_state_exact(state_word) != Some(expected) {
            proc_group_exit_preclaimed_fail_stop();
        }
        for binding in &self.binding {
            binding.clear_exclusive_infallible();
        }
        self.commit_epoch.store(0, Ordering::Relaxed);
        for word in &self.record_digest_words {
            word.store(0, Ordering::Relaxed);
        }
    }
}

// SAFETY: every owner access is serialized by its private Mutex. Immutable
// cross-core borrowing invokes only immutable fields, atomics, and locked
// registry getters; no owner-local mutation or origin-affine effect occurs.
// Moving/restoring/dropping remains bound to the exact origin core+MPIDR+nonce.
// The HRTB read callback cannot return a borrowed owner, and never claims ACTIVE.
unsafe impl Sync for AarchInitialGenerationPairResidentSlotV1 {}

static AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1: [AarchInitialGenerationPairResidentSlotV1;
    crate::arch::aarch64::cpu::MAX_CORE] = [const { AarchInitialGenerationPairResidentSlotV1::new() };
    crate::arch::aarch64::cpu::MAX_CORE];
static AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AarchInitialGenerationPairResidentSlotObservationV1 {
    state_word: u64,
    binding: Option<AarchInitialGenerationPairResidentRecordBindingV1>,
}

fn aarch_initial_generation_pair_gate_observations_allow_exact_v1(
    target_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    expected_binding: AarchInitialGenerationPairResidentRecordBindingV1,
    member_nonce: u64,
    member_nonces: [u64; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1],
    slots: impl IntoIterator<Item = AarchInitialGenerationPairResidentSlotObservationV1>,
) -> bool {
    if member_nonce == 0
        || member_nonces != [member_nonce; AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1]
        || !expected_binding.identities.contains(&target_identity)
    {
        return false;
    }
    let mut matched_phase = None;
    for slot in slots {
        if slot.state_word == 0 {
            continue;
        }
        let state_nonce = aarch_initial_generation_pair_resident_nonce_v1(slot.state_word);
        if state_nonce == member_nonce && slot.binding != Some(expected_binding) {
            return false;
        }
        let Some(binding) = slot.binding else {
            continue;
        };
        if binding.identities.contains(&target_identity)
            || binding == expected_binding
            || state_nonce == member_nonce
        {
            if binding != expected_binding
                || state_nonce != member_nonce
                || matched_phase
                    .replace(aarch_initial_generation_pair_resident_phase_v1(
                        slot.state_word,
                    ))
                    .is_some()
            {
                return false;
            }
        }
    }
    matched_phase == Some(AARCH_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1)
}

/// AArch64's additive execution gate for one authoritative current generic
/// cohort record. Scalar N=1 records remain on the common admission contract
/// only when no resident-pair marker exists. N=2 records can execute only
/// through one exact ACTIVE resident binding; every missing/torn/duplicate or
/// non-ACTIVE observation is closed. No resident owner cell is read here.
pub(crate) fn aarch_initial_generation_pair_execution_gate_allows_exact_v1(
    full_pid: u32,
    authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
) -> bool {
    let Some(target_identity) = authority.identity_for_pid_exact(full_pid) else {
        return false;
    };
    let Some(member_nonce) =
        crate::sched::execution_retirement::execution_pair_resident_member_nonce_exact_v1(full_pid)
    else {
        return false;
    };
    match authority.participant_count() {
        1 => return member_nonce == 0,
        2 => {}
        _ => return false,
    }
    if member_nonce == 0 {
        return false;
    }
    let Some(expected_binding) =
        AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(authority)
    else {
        return false;
    };
    let member_nonces = expected_binding.identities.map(|identity| {
        crate::sched::execution_retirement::execution_pair_resident_member_nonce_exact_v1(
            identity.full_pid(),
        )
        .unwrap_or(0)
    });
    if member_nonces.contains(&0) {
        return false;
    }
    let slots = (0..crate::arch::aarch64::cpu::MAX_CORE).map(|index| {
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[index];
        let state_word = slot.state.load(Ordering::Acquire);
        AarchInitialGenerationPairResidentSlotObservationV1 {
            state_word,
            binding: slot.binding_for_stable_state_exact(state_word),
        }
    });
    aarch_initial_generation_pair_gate_observations_allow_exact_v1(
        target_identity,
        expected_binding,
        member_nonce,
        member_nonces,
        slots,
    )
}

/// Nonwaiting borrow of the exact resident endpoint family. The owner cell
/// stays locked through the callback; neither owner nor witness can escape.
#[cfg(not(test))]
pub(crate) fn with_initial_pair_memory_read<R>(
    contexts: &[crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1; 2],
    pair: &crate::memory::mapping_lease::AddressSpaceMutationBatchGuardV1,
    callback: impl for<'a> FnOnce(
        [Option<crate::protected_endpoint::ProtectedEndpointMemoryReadWitnessV1<'a>>; 2],
        &[crate::protected_endpoint::ProtectedEndpointExtentReadWitnessV1<'a>],
    ) -> Result<R, ()>,
) -> Result<R, ()> {
    resident_owner_read::with_resident_owner_set_read::<_, _, { crate::arch::aarch64::cpu::MAX_CORE }>(
        core::array::from_fn(|index| {
            let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[index];
            (&slot.state, &slot.owner)
        }),
        |index, state, owner| {
            let Some(owner) = owner else {
                return state == 0;
            };
            state != 0
                && aarch_initial_generation_pair_resident_phase_v1(state)
                    == AARCH_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1
                && owner.armed
                && owner.origin_core == index
                && crate::arch::aarch64::cpu::core_mpidr(index) == Some(owner.origin_mpidr)
                && owner.nonce == aarch_initial_generation_pair_resident_nonce_v1(state)
                && AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[index]
                    .binding_for_stable_state_exact(state)
                    == AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(owner.authority)
                && owner.authority.ordered_pair_identities_exact() == Some(owner.identities)
                && owner.member_markers.as_ref()
                    .is_some_and(|markers| markers.retained_exact(owner.identities, owner.nonce))
                && owner.identities.iter().all(|identity| {
                    crate::proc::unpublished_generation::current_execution_generation_record_observation_for_pid_exact(identity.full_pid())
                        == Some(owner.authority)
                })
        },
        |owners| {
            let mut auxiliaries: heapless::Vec<_, { crate::arch::aarch64::cpu::MAX_CORE }> =
                heapless::Vec::new();
            for (index, owner) in owners.iter().enumerate() {
                let Some(owner) = owner else {
                    continue;
                };
                if owners[..index].iter().flatten().any(|other| {
                    other
                        .identities
                        .iter()
                        .any(|identity| owner.identities.contains(identity))
                }) {
                    return Err(());
                }
                auxiliaries
                    .push(owner.auxiliary.as_ref().ok_or(())?)
                    .map_err(|_| ())?;
            }
            crate::protected_endpoint::with_memory_cohort_set_read(
                &auxiliaries,
                contexts,
                pair,
                callback,
            )
        },
    )
}

fn next_aarch_initial_generation_pair_resident_nonce_v1() -> u64 {
    loop {
        let current = AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1.load(Ordering::Relaxed);
        if current == 0 || current >= AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1 {
            proc_group_exit_preclaimed_fail_stop();
        }
        if AARCH_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1
            .compare_exchange_weak(current, current + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return current;
        }
    }
}

type AarchInitialGenerationPairResidentOwnerGuardV1 =
    crate::sync::MutexGuard<'static, Option<AarchInitialGenerationPairResidentOwnerV1>>;

#[must_use = "the resident slot reservation must cross the selector once or clear exact known loss"]
pub(crate) struct AarchInitialGenerationPairResidentReservationV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
    member_markers:
        Option<crate::sched::execution_retirement::ProductionExecutionPairResidentMemberMarkersV1>,
    origin_core: usize,
    origin_mpidr: u64,
    nonce: u64,
    owner_guard: Option<AarchInitialGenerationPairResidentOwnerGuardV1>,
    armed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

pub(crate) fn reserve_aarch_initial_generation_pair_resident_exact_v1(
    authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
) -> Result<AarchInitialGenerationPairResidentReservationV1, ProcError> {
    let binding =
        AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(authority)
            .ok_or(ProcError::InvalidPid)?;
    let identities = binding.identities;
    if !aarch_initial_generation_pair_identities_are_exact(identities) {
        return Err(ProcError::InvalidPid);
    }
    let (origin_core, origin_mpidr) =
        aarch_initial_generation_pair_current_origin_exact_v1().ok_or(ProcError::Busy)?;
    let slot = AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1
        .get(origin_core)
        .ok_or(ProcError::Busy)?;
    let owner_guard = slot.owner.try_lock().ok_or(ProcError::Busy)?;
    if owner_guard.is_some() {
        return Err(ProcError::Busy);
    }
    let nonce = next_aarch_initial_generation_pair_resident_nonce_v1();
    let reserved = aarch_initial_generation_pair_resident_word_v1(
        AARCH_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
        nonce,
    );
    slot.state
        .compare_exchange(0, reserved, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| ProcError::Busy)?;
    for (binding, identity) in slot.binding.iter().zip(identities) {
        binding.write_reserved_infallible(identity);
    }
    slot.commit_epoch
        .store(binding.commit_epoch, Ordering::Relaxed);
    for (target, word) in slot
        .record_digest_words
        .iter()
        .zip(binding.record_digest_words)
    {
        target.store(word, Ordering::Relaxed);
    }
    if slot.binding_for_stable_state_exact(reserved) != Some(binding) {
        slot.state.store(
            aarch_initial_generation_pair_resident_word_v1(
                AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                nonce,
            ),
            Ordering::Release,
        );
        proc_group_exit_preclaimed_fail_stop();
    }
    let member_markers = match crate::sched::execution_retirement::
        reserve_execution_pair_resident_member_markers_exact_v1(identities, nonce)
    {
        Ok(markers) => markers,
        Err(_) => {
            slot.clear_binding_before_empty_infallible(reserved, binding);
            if slot
                .state
                .compare_exchange(reserved, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                slot.state.store(
                    aarch_initial_generation_pair_resident_word_v1(
                        AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                        nonce,
                    ),
                    Ordering::Release,
                );
                proc_group_exit_preclaimed_fail_stop();
            }
            return Err(ProcError::Busy);
        }
    };
    Ok(AarchInitialGenerationPairResidentReservationV1 {
        identities,
        authority,
        member_markers: Some(member_markers),
        origin_core,
        origin_mpidr,
        nonce,
        owner_guard: Some(owner_guard),
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

impl AarchInitialGenerationPairResidentReservationV1 {
    fn current_origin_is_exact(&self) -> bool {
        aarch_initial_generation_pair_current_origin_exact_v1()
            == Some((self.origin_core, self.origin_mpidr))
    }

    fn begin_selector_attempt_infallible(
        mut self,
    ) -> AarchInitialGenerationPairResidentSelectorPendingV1 {
        if !self.armed
            || !self.current_origin_is_exact()
            || self
                .member_markers
                .as_ref()
                .is_none_or(|markers| !markers.retained_exact(self.identities, self.nonce))
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let reserved = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
            self.nonce,
        );
        let pending = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            self.nonce,
        );
        let binding =
            AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(self.authority)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if slot.binding_for_stable_state_exact(reserved) != Some(binding)
            || slot
                .state
                .compare_exchange(reserved, pending, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            slot.state.store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let member_markers = self
            .member_markers
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let owner_guard = self
            .owner_guard
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.armed = false;
        AarchInitialGenerationPairResidentSelectorPendingV1 {
            identities: self.identities,
            authority: self.authority,
            member_markers: Some(member_markers),
            origin_core: self.origin_core,
            origin_mpidr: self.origin_mpidr,
            nonce: self.nonce,
            owner_guard: Some(owner_guard),
            armed: true,
            _not_send_sync: core::marker::PhantomData,
        }
    }
}

impl Drop for AarchInitialGenerationPairResidentReservationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if !self.current_origin_is_exact() {
            if let Some(markers) = self.member_markers.take() {
                core::mem::forget(markers);
            }
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let reserved = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
            self.nonce,
        );
        let binding =
            AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(self.authority)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if slot.binding_for_stable_state_exact(reserved) != Some(binding) {
            if let Some(markers) = self.member_markers.take() {
                core::mem::forget(markers);
            }
            slot.state.store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        self.member_markers
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .clear_outside_raw_committed_window_infallible();
        slot.clear_binding_before_empty_infallible(reserved, binding);
        if slot
            .state
            .compare_exchange(reserved, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            slot.state.store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        self.armed = false;
    }
}

/// Move-only owner of the exact closed pair gate spanning materialization and
/// the single common selector attempt.
#[must_use = "selector-pending resident pair must install, clear known loss, or quarantine"]
struct AarchInitialGenerationPairResidentSelectorPendingV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
    member_markers:
        Option<crate::sched::execution_retirement::ProductionExecutionPairResidentMemberMarkersV1>,
    origin_core: usize,
    origin_mpidr: u64,
    nonce: u64,
    owner_guard: Option<AarchInitialGenerationPairResidentOwnerGuardV1>,
    armed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

/// Borrow-scoped proof that both exact member markers and their immutable
/// resident binding are published while the sole pair gate remains closed.
struct AarchInitialGenerationPairClosedExecutionGateWitnessV1<'pending> {
    pending: &'pending AarchInitialGenerationPairResidentSelectorPendingV1,
}

impl AarchInitialGenerationPairClosedExecutionGateWitnessV1<'_> {
    fn identities(&self) -> AarchInitialGenerationIdentityPairV1 {
        self.pending.identities
    }

    fn revalidate_exact(&self) -> bool {
        self.pending.closed_gate_exact()
    }

    fn authority(
        &self,
    ) -> crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1 {
        self.pending.authority
    }

    fn retains_member_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.revalidate_exact() && self.pending.identities.contains(&identity)
    }
}

impl AarchInitialGenerationPairResidentSelectorPendingV1 {
    fn current_origin_is_exact(&self) -> bool {
        aarch_initial_generation_pair_current_origin_exact_v1()
            == Some((self.origin_core, self.origin_mpidr))
    }

    fn closed_gate_exact(&self) -> bool {
        if !self.armed
            || !self.current_origin_is_exact()
            || self
                .member_markers
                .as_ref()
                .is_none_or(|markers| !markers.retained_exact(self.identities, self.nonce))
        {
            return false;
        }
        let pending = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            self.nonce,
        );
        AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core]
            .binding_for_stable_state_exact(pending)
            == AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(
                self.authority,
            )
    }

    fn closed_execution_gate_witness_exact(
        &self,
        identities: AarchInitialGenerationIdentityPairV1,
    ) -> Option<AarchInitialGenerationPairClosedExecutionGateWitnessV1<'_>> {
        (identities == self.identities && self.closed_gate_exact())
            .then_some(AarchInitialGenerationPairClosedExecutionGateWitnessV1 { pending: self })
    }

    fn transition_exact_infallible(&mut self, from_phase: u8, to_phase: u8) {
        if !self.armed
            || !self.current_origin_is_exact()
            || self
                .member_markers
                .as_ref()
                .is_none_or(|markers| !markers.retained_exact(self.identities, self.nonce))
        {
            if let Some(markers) = self.member_markers.take() {
                core::mem::forget(markers);
            }
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let from = aarch_initial_generation_pair_resident_word_v1(from_phase, self.nonce);
        let to = aarch_initial_generation_pair_resident_word_v1(to_phase, self.nonce);
        if slot.binding_for_stable_state_exact(from)
            != AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(
                self.authority,
            )
            || slot
                .state
                .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            slot.state.store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            if let Some(markers) = self.member_markers.take() {
                core::mem::forget(markers);
            }
            self.armed = false;
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    fn clear_after_known_selector_loss_infallible(mut self) {
        if !self.closed_gate_exact() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let pending = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            self.nonce,
        );
        let binding =
            AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(self.authority)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if slot.binding_for_stable_state_exact(pending) != Some(binding) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.member_markers
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .clear_outside_raw_committed_window_infallible();
        slot.clear_binding_before_empty_infallible(pending, binding);
        if slot
            .state
            .compare_exchange(pending, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            slot.state.store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.armed = false;
    }

    fn install_published_infallible(
        mut self,
        published: AarchPublishedInitialGenerationPairV1<AarchInitialGenerationPairExtentOwnerV1>,
    ) -> AarchInitialGenerationPairInstalledReceiptV1 {
        self.transition_exact_infallible(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_INSTALLING_V1,
        );
        let member_markers = self
            .member_markers
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let owner = published.into_resident_owner_infallible(
            self.origin_core,
            self.origin_mpidr,
            self.nonce,
            self.authority,
            member_markers,
        );
        if owner.identities != self.identities
            || !owner.resident_exact()
            || owner.authority != self.authority
        {
            core::mem::forget(owner);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let installing = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_INSTALLING_V1,
            self.nonce,
        );
        if slot.binding_for_stable_state_exact(installing)
            != AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(
                self.authority,
            )
        {
            core::mem::forget(owner);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        // INSTALLING is exclusive for this exact origin+nonce, so no other
        // reader can observe an uninitialized or partially written owner.
        let guard = self
            .owner_guard
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if guard.is_some() {
            core::mem::forget(owner);
            proc_group_exit_preclaimed_fail_stop();
        }
        **guard = Some(owner);
        slot.state.store(
            aarch_initial_generation_pair_resident_word_v1(
                AARCH_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1,
                self.nonce,
            ),
            Ordering::Release,
        );
        self.armed = false;
        AarchInitialGenerationPairInstalledReceiptV1 {
            identities: self.identities,
            origin_core: self.origin_core,
            origin_mpidr: self.origin_mpidr,
            nonce: self.nonce,
            armed: true,
        }
    }
}

impl Drop for AarchInitialGenerationPairResidentSelectorPendingV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core]
            .state
            .store(
                aarch_initial_generation_pair_resident_word_v1(
                    AARCH_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
        if let Some(markers) = self.member_markers.take() {
            core::mem::forget(markers);
        }
        self.armed = false;
        proc_group_exit_preclaimed_fail_stop();
    }
}

/// One-shot continuation from installed pair to its first peer runnable source.
/// The resident owner stays retained; dropping this continuation cannot silently
/// leave an ACTIVE pair without a peer execution source.
#[derive(Debug)]
#[must_use = "installed pair must publish its initial peer dispatch exactly once"]
pub(crate) struct AarchInitialGenerationPairInstalledReceiptV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    origin_core: usize,
    origin_mpidr: u64,
    nonce: u64,
    armed: bool,
}

impl AarchInitialGenerationPairInstalledReceiptV1 {
    pub(crate) const fn identities(&self) -> AarchInitialGenerationIdentityPairV1 {
        self.identities
    }

    /// Publish one initial member's canonical self-Root after the pair selector,
    /// before either member is dispatched. The installed receipt, rather than a
    /// PID or generic claim, authorizes this boot-only resource birth. All
    /// fallible work precedes the existing atomic CapSlot/RES publication suffix.
    #[cfg(not(test))]
    pub(crate) fn publish_initial_member_root_capability_exact(
        &self,
        pid: u32,
    ) -> Result<(), ProcError> {
        use crate::cap::resid::ResId;
        use abi::capability::CapabilityDomain;
        let peer = self
            .identities
            .iter()
            .find(|identity| identity.full_pid() != pid)
            .ok_or(ProcError::InvalidPid)?
            .full_pid();
        if !self.revalidate_initial_dispatch_exact(pid, peer) {
            return Err(ProcError::Busy);
        }
        let namespace = crate::namespace::binding(pid).ok_or(ProcError::Busy)?;
        let resource =
            ResId::try_make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).ok_or(ProcError::InvalidPid)?;
        let claim = crate::RES_TABLE
            .claim_with_publication_custody(resource, pid)
            .map_err(|_| ProcError::Busy)?;
        // A pre-existing same-owner resource is not permission to repair,
        // overwrite or replay a publication from another boot attempt.
        let authority = claim
            .newly_acquired_authority_exact(resource, pid)
            .ok_or(ProcError::Busy)?;
        let rights = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
        let capability = crate::cap::Capability {
            res_id: resource.0,
            rights,
            mac: crate::cap::make_mac(resource.0, rights),
        };
        if !crate::cap::verify_with_authority(&capability, authority)
            || !self.revalidate_initial_dispatch_exact(pid, peer)
        {
            return Err(ProcError::Busy);
        }
        let publication = crate::cap::table::reserve_hidden_publication(
            pid,
            capability,
            namespace.pid,
            CapabilityDomain::PID,
            true,
        )
        .map_err(|_| ProcError::Busy)?;
        publication.commit_infallible_with_resource_claim(claim);
        // Once committed this is an ordinary owned RES/CapSlot. The existing
        // exact pair group terminal retires it with the member's other resources.
        Ok(())
    }

    /// Publish the same fresh claims retained from the actual process heads.
    /// Installed identity and firmware are rechecked; neither copied BootInfo
    /// nor another claim attempt can replace that custody before dispatch.
    #[cfg(not(test))]
    pub(crate) fn publish_initial_member_firmware_irq_endowment_exact(
        &self,
        mut endowment: crate::arch::aarch64::pci::PreparedInitialFirmwareIrqEndowmentV1,
    ) -> Result<(), ProcError> {
        use crate::cap::resid::ResId;
        use abi::capability::CapabilityDomain;
        let pid = endowment.owner_full_pid();
        let peer = self
            .identities
            .iter()
            .find(|identity| identity.full_pid() != pid)
            .ok_or(ProcError::InvalidPid)?
            .full_pid();
        if !self.revalidate_initial_dispatch_exact(pid, peer)
            || !self.identities.contains(&endowment.identity())
            || !endowment.revalidate_actual_inventory()
        {
            return Err(ProcError::Busy);
        }
        let namespace = crate::namespace::binding(pid).ok_or(ProcError::Busy)?;
        endowment.begin_publication(); // unknown suffix retains undecided claims
        for index in 0..endowment.capabilities().len() {
            let token = endowment.capabilities()[index];
            let resource = ResId::try_make(1, token.res_id & 0x0fff_ffff)
                .filter(|res| res.0 == token.res_id)
                .ok_or(ProcError::InvalidPid)?;
            if resource.ty() != 1
                || token.rights != abi::pci_irq::RIGHTS
                || !(32..256).contains(&(token.res_id & 0x0fff_ffff))
                || !self.revalidate_initial_dispatch_exact(pid, peer)
            {
                return Err(ProcError::Busy);
            }
            let authority = endowment
                .claim(index)
                .filter(|held| held.capability() == token)
                .and_then(|held| held.authority_exact(pid))
                .ok_or(ProcError::Busy)?;
            let capability = crate::cap::Capability {
                res_id: token.res_id,
                rights: token.rights,
                mac: token.mac,
            };
            if !crate::cap::verify_with_authority(&capability, authority)
                || !self.revalidate_initial_dispatch_exact(pid, peer)
            {
                return Err(ProcError::Busy);
            }
            let publication = crate::cap::table::reserve_hidden_publication(
                pid,
                capability,
                namespace.pid,
                CapabilityDomain::PID,
                true,
            )
            .map_err(|_| ProcError::Busy)?;
            let held = endowment
                .take_claim(index)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            publication.commit_infallible_with_resource_claim(held.into_publication_custody());
        }
        Ok(())
    }

    pub(crate) fn revalidate_initial_dispatch_exact(&self, boot_pid: u32, peer_pid: u32) -> bool {
        if !self.armed
            || self.nonce == 0
            || boot_pid == peer_pid
            || self.origin_core != 0
            || aarch_initial_generation_pair_current_origin_exact_v1()
                != Some((self.origin_core, self.origin_mpidr))
            || !self
                .identities
                .iter()
                .any(|identity| identity.full_pid() == boot_pid)
            || !self
                .identities
                .iter()
                .any(|identity| identity.full_pid() == peer_pid)
        {
            return false;
        }
        let slot = &AARCH_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let expected_state = aarch_initial_generation_pair_resident_word_v1(
            AARCH_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1,
            self.nonce,
        );
        self.identities.iter().all(|identity| {
            let pid = identity.full_pid();
            let Some(authority) = crate::proc::unpublished_generation::
                current_execution_generation_record_observation_for_pid_exact(pid)
            else { return false; };
            authority.ordered_pair_identities_exact() == Some(self.identities)
                && crate::sched::execution_retirement::execution_pair_resident_member_nonce_exact_v1(pid)
                    == Some(self.nonce)
                && slot.state.load(Ordering::Acquire) == expected_state
                && slot.binding_for_stable_state_exact(expected_state)
                    == AarchInitialGenerationPairResidentRecordBindingV1::from_authority_exact(authority)
                && aarch_initial_generation_pair_execution_gate_allows_exact_v1(pid, authority)
        })
    }

    pub(crate) fn publish_initial_peer_dispatch_infallible(mut self, boot_pid: u32) {
        let Some(peer_pid) = self
            .identities
            .iter()
            .map(|identity| identity.full_pid())
            .find(|pid| *pid != boot_pid)
        else {
            proc_group_exit_preclaimed_fail_stop();
        };
        crate::sched::arch::publish_initial_pair_peer_run_queue_infallible(
            &self, boot_pid, peer_pid,
        );
        self.armed = false;
    }
}

impl Drop for AarchInitialGenerationPairInstalledReceiptV1 {
    fn drop(&mut self) {
        if self.armed {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

/// Published AArch64 pair custody before same-origin resident installation.
#[must_use = "published AArch64 pair custody must enter the exact lifecycle owner"]
pub(crate) struct AarchPublishedInitialGenerationPairV1<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    identities: AarchInitialGenerationIdentityPairV1,
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
    runtime_handoff: Option<AarchInitialGenerationRuntimeCustodyPairReservationV1>,
    retirement_authorities: Option<
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    >,
    auxiliary: Option<
        crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            crate::arch::aarch64::paging::CommittedUnpublishedUserMappingsV1,
            ExtentOwner,
        >,
    >,
    armed: bool,
}

impl<ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1> Drop
    for AarchPublishedInitialGenerationPairV1<ExtentOwner>
{
    fn drop(&mut self) {
        if self.armed {
            if let Some(runtime_handoff) = self.runtime_handoff.take() {
                core::mem::forget(runtime_handoff);
            }
            if let Some(retirement_authorities) = self.retirement_authorities.take() {
                core::mem::forget(retirement_authorities);
            }
            if let Some(auxiliary) = self.auxiliary.take() {
                core::mem::forget(auxiliary);
            }
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

impl AarchPublishedInitialGenerationPairV1<AarchInitialGenerationPairExtentOwnerV1> {
    fn into_resident_owner_infallible(
        mut self,
        origin_core: usize,
        origin_mpidr: u64,
        nonce: u64,
        authority: crate::proc::unpublished_generation::ExecutionGenerationCohortRecordObservationV1,
        member_markers:
            crate::sched::execution_retirement::ProductionExecutionPairResidentMemberMarkersV1,
    ) -> AarchInitialGenerationPairResidentOwnerV1 {
        let commit_identity = self.commit_receipt.commit_identity();
        if !self.armed
            || origin_core >= crate::arch::aarch64::cpu::MAX_CORE
            || nonce == 0
            || !self.commit_receipt.integrity_is_exact()
            || self
                .commit_receipt
                .admissions()
                .map(|admission| admission.identity())
                != self.identities
            || authority.ordered_pair_identities_exact() != Some(self.identities)
            || authority.selector_identity() != self.commit_receipt.selector_identity()
            || authority.record_word() != self.commit_receipt.record_word()
            || authority.commit_epoch() != commit_identity.commit_epoch()
            || authority.participant_digest() != commit_identity.participant_digest()
            || authority.auxiliary_digest() != commit_identity.auxiliary_digest()
            || authority.record_digest() != self.commit_receipt.record_digest()
            || !member_markers.retained_exact(self.identities, nonce)
        {
            core::mem::forget(member_markers);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let runtime_handoff = self
            .runtime_handoff
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let retirement_authorities = self
            .retirement_authorities
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        runtime_handoff
            .finish_runtime_handoff_infallible(self.commit_receipt, retirement_authorities);
        let auxiliary = self
            .auxiliary
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if !auxiliary.visible_retained_pair_exact(self.identities) {
            core::mem::forget(auxiliary);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let owner = AarchInitialGenerationPairResidentOwnerV1 {
            identities: self.identities,
            authority,
            member_markers: Some(member_markers),
            auxiliary: Some(auxiliary),
            origin_core,
            origin_mpidr,
            nonce,
            armed: true,
        };
        self.armed = false;
        owner
    }
}

#[must_use = "the exact AArch64 common-CAS outcome retains every concrete owner"]
pub(crate) enum AarchInitialGenerationPairCommitOutcomeV1<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    Published(AarchPublishedInitialGenerationPairV1<ExtentOwner>),
    RolledBack(
        #[allow(
            dead_code,
            reason = "the production boot origin retains the known-loss payload as one non-retry move-only terminal"
        )]
        AarchRolledBackInitialGenerationPairV1,
    ),
}

/// Exact AArch64 C3.4b common-selector suffix. `commit_with_materializer` owns
/// the one common selector CAS; no other CAS, retry, or fallback exists in the
/// architecture compositor.
fn commit_aarch_initial_generation_pair_exact_v1<
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    prepared: PreparedAarchInitialGenerationPairCommitV1<ExtentOwner>,
    resident: &AarchInitialGenerationPairResidentSelectorPendingV1,
) -> AarchInitialGenerationPairCommitOutcomeV1<ExtentOwner> {
    let authority = prepared
        .authority_observation_exact()
        .filter(|authority| *authority == resident.authority && resident.closed_gate_exact())
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    let cohort = prepared.into_cohort_exact();
    if cohort.record_authority_observation_exact() != Some(authority) {
        core::mem::forget(cohort);
        proc_group_exit_preclaimed_fail_stop();
    }
    let commit_identity = cohort.commit_identity();
    let post_cas = match cohort.commit_with_materializer(
        commit_identity,
        |resources, auxiliary, materializer_commit| {
            let auxiliary_identities =
                crate::proc::unpublished_generation::ExecutionGenerationCohortAuxiliaryCustodyV1::<
                    AARCH_INITIAL_GENERATION_PAIR_PARTICIPANT_COUNT_V1,
                >::participant_identities_exact(auxiliary)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            if materializer_commit != commit_identity
                || resources[0].identities != auxiliary_identities
            {
                proc_group_exit_preclaimed_fail_stop();
            }
            let closed_gate = resident
                .closed_execution_gate_witness_exact(resources[0].identities)
                .filter(|gate| gate.authority() == authority)
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            AarchInitialGenerationPairResourceOwnersV1::
                materialize_pair_before_selector_cas_infallible(
                    resources,
                    materializer_commit,
                    &closed_gate,
                );
            if !closed_gate.revalidate_exact() {
                proc_group_exit_preclaimed_fail_stop();
            }
            AarchInitialGenerationPairResourceOwnersV1::
                stage_common_auxiliary_with_hidden_mapping_witness_before_selector_cas_infallible(
                    resources,
                    auxiliary,
                    materializer_commit,
                );
            if !closed_gate.revalidate_exact() {
                proc_group_exit_preclaimed_fail_stop();
            }
        },
    ) {
        Ok(post_cas) => post_cas,
        Err((_reason, cohort)) => {
            let mut restored_resources = None;
            let cohort_rollback = cohort
                .rollback_all_before_cas(
                    commit_identity,
                    |resources, auxiliary, expected_identities| {
                        let pair =
                            AarchInitialGenerationPairResourceOwnersV1::
                                rollback_pair_before_selector_infallible(resources, auxiliary);
                        restored_resources = Some((expected_identities, pair));
                        expected_identities.map(|identity| {
                            crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                                identity, 5, true,
                            )
                        })
                    },
                )
                .unwrap_or_else(|(_, cohort)| {
                    core::mem::forget(cohort);
                    proc_group_exit_preclaimed_fail_stop()
                });
            let (identities, (owners, storages)) =
                restored_resources.unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            return AarchInitialGenerationPairCommitOutcomeV1::RolledBack(
                AarchRolledBackInitialGenerationPairV1 {
                    identities,
                    owners,
                    storages,
                    cohort_rollback,
                },
            );
        }
    };
    let published = post_cas;
    let commit_receipt = match published
        .owner_local_commit_receipt_projection_exact()
        .filter(|receipt| {
            receipt.integrity_is_exact() && receipt.commit_identity() == commit_identity
        }) {
        Some(receipt) => receipt,
        None => {
            core::mem::forget(published);
            proc_group_exit_preclaimed_fail_stop()
        }
    };
    let (resources, auxiliary, retirement_authorities) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|(_, published)| {
            core::mem::forget(published);
            proc_group_exit_preclaimed_fail_stop()
        });
    let identities = commit_receipt
        .admissions()
        .map(|admission| admission.identity());
    let runtime_handoff =
        AarchInitialGenerationPairResourceOwnersV1::retain_runtime_handoff_pair_infallible(
            resources,
            &commit_receipt,
            &retirement_authorities,
        );
    AarchInitialGenerationPairCommitOutcomeV1::Published(AarchPublishedInitialGenerationPairV1 {
        identities,
        commit_receipt,
        runtime_handoff: Some(runtime_handoff),
        retirement_authorities: Some(retirement_authorities),
        auxiliary: Some(auxiliary),
        armed: true,
    })
}

#[must_use = "the selector result must install, clear exact known loss, or remain quarantined"]
pub(crate) enum AarchInitialGenerationPairResidentInstallOutcomeV1 {
    Published(AarchInitialGenerationPairInstalledReceiptV1),
    RolledBack(AarchRolledBackInitialGenerationPairV1),
}

/// One non-retry production suffix for the AArch64 D4 boot origin.
///
/// The caller reserves the exact same-core, same-MPIDR resident slot before
/// the selector attempt. A successful CAS closes the runtime handoff guard,
/// then installs the concrete common auxiliary before ACTIVE is published.
// The prepare and commit phases each move the full rollback aggregate.
// Keep commit temporaries off the initial boot frame during preparation.
#[inline(never)]
pub(crate) fn commit_and_activate_aarch_initial_generation_pair_exact_v1(
    prepared: PreparedAarchInitialGenerationPairCommitV1<AarchInitialGenerationPairExtentOwnerV1>,
    resident: AarchInitialGenerationPairResidentReservationV1,
) -> AarchInitialGenerationPairResidentInstallOutcomeV1 {
    if prepared.authority_observation_exact() != Some(resident.authority)
        || resident.authority.ordered_pair_identities_exact() != Some(resident.identities)
    {
        core::mem::forget(prepared);
        core::mem::forget(resident);
        proc_group_exit_preclaimed_fail_stop();
    }
    let resident = resident.begin_selector_attempt_infallible();
    match commit_aarch_initial_generation_pair_exact_v1(prepared, &resident) {
        AarchInitialGenerationPairCommitOutcomeV1::Published(published) => {
            AarchInitialGenerationPairResidentInstallOutcomeV1::Published(
                resident.install_published_infallible(published),
            )
        }
        AarchInitialGenerationPairCommitOutcomeV1::RolledBack(rolled_back) => {
            resident.clear_after_known_selector_loss_infallible();
            AarchInitialGenerationPairResidentInstallOutcomeV1::RolledBack(rolled_back)
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchInitialGenerationResourcePhaseV1 {
    Prepared,
    HiddenMaterialized,
    VisibleRetained,
    Terminal,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Named exact aggregate for one AArch64 fresh generation.
///
/// Every fallible allocation, registry reservation, and root registration is
/// retained here before common staging. The materializer completes all global
/// writes while the selector still hides them; the post-CAS trait transition
/// performs only owner-local phase moves and read-only exact revalidation.
#[must_use = "AArch64 initial generation resources must publish or roll back exactly"]
pub(crate) struct AarchInitialGenerationResourceOwnersV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    planned_address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    phase: AarchInitialGenerationResourcePhaseV1,
    build: Option<FreshProcAddressSpaceBuildV1>,
    page_tables: Option<crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1>,
    page_transfer:
        Option<crate::arch::aarch64::paging::PreparedUnpublishedUserPageTablesTransferV1>,
    bootinfo: Option<crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1>,
    memory: Option<crate::memory::proc_mem::AarchUnpublishedForkMemoryV1>,
    runtime: Option<AarchRuntimeGenerationCohortCustodiesV1>,
    address_identity: Option<
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    >,
    creation_admission: Option<
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    >,
    mapping_prepared: Option<crate::memory::mapping_lease::PreparedUnpublishedPidAttachV1>,
    mapping_hidden: Option<crate::memory::mapping_lease::HiddenUnpublishedPidAttachOwnerV1>,
    execution_user_access: Option<crate::sched::PreparedExecutionUserAccessRootRegistrationV1>,
    proc_slot: Option<AarchHiddenProcSlotPublicationV1>,
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    runtime_reservation: Option<AarchInitialGenerationRuntimeCustodyReservationV1>,
    runtime_handoff: Option<AarchHiddenInitialGenerationRuntimeCustodyHandoffV1>,
    visible_runtime_handoff: Option<AarchVisibleInitialGenerationRuntimeCustodyHandoffV1>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl AarchInitialGenerationResourceOwnersV1 {
    #[allow(clippy::too_many_arguments)]
    fn prepared(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        build: FreshProcAddressSpaceBuildV1,
        page_tables: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
        bootinfo: crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
        memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
        runtime: AarchRuntimeGenerationCohortCustodiesV1,
        address_identity: crate::proc::execution_address_identity::
            ProcExecutionAddressIdentityCohortCustodyV1,
        creation_admission: crate::sched::execution_retirement::
            ProductionExecutionCreationAdmissionCohortCustodyV1,
        mapping_prepared: crate::memory::mapping_lease::PreparedUnpublishedPidAttachV1,
        execution_user_access: crate::sched::PreparedExecutionUserAccessRootRegistrationV1,
        runtime_reservation: AarchInitialGenerationRuntimeCustodyReservationV1,
    ) -> Self {
        let planned_address_identity = address_identity.planned_identity();
        Self {
            identity,
            planned_address_identity,
            phase: AarchInitialGenerationResourcePhaseV1::Prepared,
            build: Some(build),
            page_tables: Some(page_tables),
            page_transfer: None,
            bootinfo: Some(bootinfo),
            memory: Some(memory),
            runtime: Some(runtime),
            address_identity: Some(address_identity),
            creation_admission: Some(creation_admission),
            mapping_prepared: Some(mapping_prepared),
            mapping_hidden: None,
            execution_user_access: Some(execution_user_access),
            proc_slot: None,
            address_pin: None,
            runtime_reservation: Some(runtime_reservation),
            runtime_handoff: None,
            visible_runtime_handoff: None,
        }
    }

    const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    fn materialize_hidden_before_selector_cas_infallible(&mut self) {
        if self.phase != AarchInitialGenerationResourcePhaseV1::Prepared
            || self.page_transfer.is_some()
            || self.mapping_hidden.is_some()
            || self.proc_slot.is_some()
            || self.address_pin.is_some()
            || self.runtime_handoff.is_some()
            || self.visible_runtime_handoff.is_some()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        let mut page_tables = self
            .page_tables
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let bootinfo = self
            .bootinfo
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if page_tables.reattach_bootinfo_seal_owner(bootinfo).is_err() {
            core::mem::forget(page_tables);
            proc_group_exit_preclaimed_fail_stop();
        }
        let planned_address = self.planned_address_identity;
        let page_transfer = page_tables
            .prepare_proc_transfer(planned_address)
            .unwrap_or_else(|page_tables| {
                core::mem::forget(page_tables);
                proc_group_exit_preclaimed_fail_stop()
            });

        let runtime = self
            .runtime
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_hidden_staging_infallible();
        self.runtime = Some(runtime);
        let address_identity = self
            .address_identity
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_hidden_staging_infallible();
        let address_pin = address_identity
            .pin_hidden_exact()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.address_identity = Some(address_identity);
        self.address_pin = Some(address_pin);
        let creation_admission = self
            .creation_admission
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_hidden_staging_infallible(abi::proc::ENV_CREATION_PHASE_CREATING);
        self.creation_admission = Some(creation_admission);
        let mapping_hidden = self
            .mapping_prepared
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .commit_hidden_infallible();
        let gate = self
            .execution_user_access
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if gate.root() != self.identity.root()
            || gate.address_space_incarnation() != mapping_hidden.address_space_incarnation()
        {
            core::mem::forget(mapping_hidden);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.mapping_hidden = Some(mapping_hidden);
        self.page_transfer = Some(page_transfer);
        self.memory
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .materialize_hidden_proc_mem_infallible();
        let entry = self
            .build
            .as_ref()
            .and_then(|build| build.registration.as_ref())
            .map(ProcTableRegistrationReservationV1::entry)
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.proc_slot = Some(AarchHiddenProcSlotPublicationV1::stage_infallible(
            self.identity,
            entry,
        ));
        self.runtime_handoff = Some(
            self.runtime_reservation
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .materialize_hidden_before_selector_cas_infallible(
                    AarchHiddenInitialGenerationRuntimeCustodyV1 {
                        identity: self.identity,
                        mapping_lease: self
                            .mapping_hidden
                            .take()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        execution_user_access: self
                            .execution_user_access
                            .take()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        runtime: self
                            .runtime
                            .take()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        address_identity: self
                            .address_identity
                            .take()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        creation_admission: self
                            .creation_admission
                            .take()
                            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop()),
                        visible_retained: false,
                    },
                ),
        );
        self.phase = AarchInitialGenerationResourcePhaseV1::HiddenMaterialized;
    }

    fn rollback_before_selector_infallible(
        mut self,
    ) -> crate::proc::unpublished_generation::GenerationRollbackReceiptV1 {
        if !matches!(
            self.phase,
            AarchInitialGenerationResourcePhaseV1::Prepared
                | AarchInitialGenerationResourcePhaseV1::HiddenMaterialized
        ) {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(pin) = self.address_pin.take()
            && pin.release_exact().is_err()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(proc_slot) = self.proc_slot.take() {
            proc_slot.rollback_hidden_infallible();
        }
        if let Some(runtime_handoff) = self.runtime_handoff.take() {
            let hidden = runtime_handoff.rollback_hidden_infallible();
            let AarchHiddenInitialGenerationRuntimeCustodyV1 {
                identity,
                mapping_lease,
                execution_user_access,
                runtime,
                address_identity,
                creation_admission,
                visible_retained,
            } = hidden;
            if identity != self.identity || visible_retained {
                core::mem::forget(mapping_lease);
                core::mem::forget(execution_user_access);
                core::mem::forget(runtime);
                core::mem::forget(address_identity);
                core::mem::forget(creation_admission);
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop();
            }
            self.mapping_hidden = Some(mapping_lease);
            self.execution_user_access = Some(execution_user_access);
            self.runtime = Some(runtime);
            self.address_identity = Some(address_identity);
            self.creation_admission = Some(creation_admission);
        }
        if self.visible_runtime_handoff.is_some() {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(mapping_hidden) = self.mapping_hidden.take() {
            mapping_hidden.rollback_before_selector_infallible();
        }
        drop(self.mapping_prepared.take());
        // MappingLease rollback must precede root-gate rollback.
        drop(self.execution_user_access.take());

        let mut page_tables = if let Some(transfer) = self.page_transfer.take() {
            transfer.rollback_before_publication_infallible()
        } else {
            let mut page_tables = self
                .page_tables
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            let bootinfo = self
                .bootinfo
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
            if page_tables.reattach_bootinfo_seal_owner(bootinfo).is_err() {
                core::mem::forget(page_tables);
                core::mem::forget(self);
                proc_group_exit_preclaimed_fail_stop();
            }
            page_tables
        };
        self.memory
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .rollback_before_selector_infallible(&mut page_tables);

        drop(self.runtime.take());
        drop(self.creation_admission.take());
        drop(self.address_identity.take());
        drop(self.runtime_reservation.take());
        let mut build = self
            .build
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if build
            .registration
            .as_mut()
            .ok_or(ProcError::Busy)
            .and_then(|registration| {
                registration
                    .attach_unpublished_user_tables(page_tables)
                    .map_err(|(error, page_tables)| {
                        core::mem::forget(page_tables);
                        error
                    })
            })
            .is_err()
        {
            core::mem::forget(build);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        drop(build);
        self.phase = AarchInitialGenerationResourcePhaseV1::Terminal;
        crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
            self.identity,
            5,
            true,
        )
    }

    fn finish_runtime_handoff_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
        retirement_authority: crate::proc::unpublished_generation::
            ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) -> FreshProcAddressSpacePublishedOwnedV1 {
        if self.phase != AarchInitialGenerationResourcePhaseV1::VisibleRetained
            || commit_receipt.admissions()[0].identity() != self.identity
            || commit_receipt.commit_identity().participant_count() != 1
        {
            core::mem::forget(retirement_authority);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.visible_runtime_handoff
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_infallible(commit_receipt, retirement_authority);
        let planned_address = self.planned_address_identity;
        self.page_transfer
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .commit_after_proc_identity_publication_infallible(planned_address);
        self.memory
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .finish_runtime_handoff_infallible();
        if self.proc_slot.is_some()
            || self.runtime_handoff.is_some()
            || self.runtime_reservation.is_some()
            || self.runtime.is_some()
            || self.address_identity.is_some()
            || self.creation_admission.is_some()
            || self.mapping_hidden.is_some()
            || self.execution_user_access.is_some()
        {
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        let address_pin = self
            .address_pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let build = self
            .build
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        self.phase = AarchInitialGenerationResourcePhaseV1::Terminal;
        build.finish_cohort_publication_infallible(address_pin)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for AarchInitialGenerationResourceOwnersV1
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if self.identity != identity
            || self.phase != AarchInitialGenerationResourcePhaseV1::Prepared
        {
            return None;
        }
        crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1::
            bootinfo_seal_digest_exact(self.bootinfo.as_ref()?, identity)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl crate::proc::unpublished_generation::ExecutionGenerationParticipantResourceCustodyV1<1>
    for AarchInitialGenerationResourceOwnersV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        _commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<1>,
    ) {
        if self.identity != identity
            || self.phase != AarchInitialGenerationResourcePhaseV1::HiddenMaterialized
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        // The single selector CAS is complete. Ordinary Proc observations
        // may now see CREATING, while the retained creation/address/runtime
        // owners still prevent execution and reclamation. Do not retain the
        // ProcTable writer across MappingLease or ProcMem transitions.
        let mut proc_slot = self
            .proc_slot
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        proc_slot.enter_visible_retained_ownership_infallible();
        proc_slot.finish_selector_publication_infallible();
        self.visible_runtime_handoff = Some(
            self.runtime_handoff
                .take()
                .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
                .enter_visible_retained_ownership_infallible(_commit_identity),
        );
        let page_tables = self
            .page_transfer
            .as_ref()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .owner_ref();
        self.memory
            .as_mut()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .enter_visible_retained_ownership_infallible(page_tables);
        self.phase = AarchInitialGenerationResourcePhaseV1::VisibleRetained;
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for AarchInitialGenerationResourceOwnersV1 {
    fn drop(&mut self) {
        if self.phase != AarchInitialGenerationResourcePhaseV1::Terminal {
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Move-only construction authority for a fresh Proc address-space identity.
/// The PID/admission/runtime reservations remain invisible while the exact
/// unpublished hierarchy is populated. Publication transfers allocator
/// custody first, then exposes a `CREATING` Proc whose run admission remains
/// closed until `FreshProcAddressSpacePublishedOwnedV1` is consumed.
#[must_use = "fresh Proc address-space construction must publish or abort invisibly"]
pub(crate) struct FreshProcAddressSpaceBuildV1 {
    registration: Option<ProcTableRegistrationReservationV1<'static>>,
    runtime_claims: Option<AarchUnpublishedRuntimeClaimsOwnerV1>,
    cap_table_claim: Option<AarchUnpublishedCapTableClaimOwnerV1>,
    custody: FreshProcAddressSpaceCustodyV1,
    state: FreshProcAddressSpaceStateV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl FreshProcAddressSpaceBuildV1 {
    pub(crate) fn pid(&self) -> u32 {
        self.registration
            .as_ref()
            .map(ProcTableRegistrationReservationV1::pid)
            .unwrap_or(0)
    }

    pub(crate) fn unpublished_user_tables_mut(
        &mut self,
    ) -> Result<&mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1, ProcError>
    {
        if self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
        {
            return Err(ProcError::Busy);
        }
        self.registration
            .as_mut()
            .and_then(ProcTableRegistrationReservationV1::unpublished_user_tables_mut)
            .ok_or(ProcError::Busy)
    }

    pub(crate) fn unpublished_generation_identity(
        &self,
    ) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
        if self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
        {
            return None;
        }
        let registration = self.registration.as_ref()?;
        let page_tables = registration.unpublished_user_tables.as_ref()?;
        let root_generation = page_tables.root_generation()?;
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            registration.pid(),
            registration.entry().cr3_phys,
            root_generation,
            u64::from(registration.pid()),
        )
    }

    fn take_unpublished_user_tables_for_cohort(
        &mut self,
    ) -> Result<crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1, ProcError> {
        if self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
        {
            return Err(ProcError::Busy);
        }
        self.registration
            .as_mut()
            .ok_or(ProcError::Busy)?
            .take_unpublished_user_tables_for_cohort()
    }

    fn bind_registration_cohort_exact(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<
        (
            crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
            crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
        ),
        ProcError,
    > {
        if self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
        {
            return Err(ProcError::Busy);
        }
        self.registration
            .as_mut()
            .ok_or(ProcError::Busy)?
            .bind_registration_cohort_exact(identity)
    }

    pub(crate) fn into_unpublished_generation_owner_parts(
        mut self,
    ) -> Result<
        (
            Self,
            AarchUnpublishedRuntimeClaimsOwnerV1,
            AarchUnpublishedCapTableClaimOwnerV1,
            crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
        ),
        (ProcError, Self),
    > {
        if self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
        {
            return Err((ProcError::Busy, self));
        }
        let bootinfo = match self
            .registration
            .as_mut()
            .and_then(ProcTableRegistrationReservationV1::unpublished_user_tables_mut)
            .ok_or(ProcError::Busy)
            .and_then(|owner| {
                owner
                    .detach_bootinfo_seal_owner()
                    .map_err(|_| ProcError::Busy)
            }) {
            Ok(bootinfo) => bootinfo,
            Err(error) => return Err((error, self)),
        };
        let runtime_claims = self
            .runtime_claims
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let cap_table_claim = self
            .cap_table_claim
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        Ok((self, runtime_claims, cap_table_claim, bootinfo))
    }

    fn reattach_bootinfo_seal_owner(
        &mut self,
        owner: crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
    ) -> Result<
        (),
        (
            ProcError,
            crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
        ),
    > {
        let Some(tables) = self
            .registration
            .as_mut()
            .and_then(ProcTableRegistrationReservationV1::unpublished_user_tables_mut)
        else {
            return Err((ProcError::Busy, owner));
        };
        tables
            .reattach_bootinfo_seal_owner(owner)
            .map_err(|(_, owner)| (ProcError::Busy, owner))
    }

    fn finish_cohort_publication_infallible(
        mut self,
        address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    ) -> FreshProcAddressSpacePublishedOwnedV1 {
        let registration = self
            .registration
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let pid = registration.pid();
        let entry = registration.entry();
        if self.runtime_claims.is_some()
            || self.cap_table_claim.is_some()
            || self.state != FreshProcAddressSpaceStateV1::BuildingUnpublished
            || self.custody != FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy
            || address_pin.pid() != pid
            || address_pin.root() != entry.cr3_phys
            || !address_pin.revalidate()
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(pid, entry.cr3_phys)
                .is_none()
        {
            core::mem::forget(registration);
            core::mem::forget(address_pin);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        registration.finish_cohort_registration_handoff_infallible();
        self.state = FreshProcAddressSpaceStateV1::PublishedOwned;
        FreshProcAddressSpacePublishedOwnedV1 {
            pid,
            shared_gate: None,
            expected_entry: entry,
            address_pin: Some(address_pin),
            state: FreshProcAddressSpaceStateV1::PublishedOwned,
            active: true,
        }
    }

    pub(crate) fn publish_shared_owned(
        mut self,
        gate: crate::sched::SharedCloneRoot,
    ) -> Result<FreshProcAddressSpacePublishedOwnedV1, ProcError> {
        let source = &gate;
        if !self
            .state
            .allows_transition_to(FreshProcAddressSpaceStateV1::PublishedOwned)
            || self.custody != FreshProcAddressSpaceCustodyV1::SharedPublishedHierarchy
        {
            return Err(ProcError::Busy);
        }
        let registration = self.registration.as_mut().ok_or(ProcError::Busy)?;
        let pid = registration.pid();
        let entry = registration.entry();
        let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
        if registration.unpublished_user_tables.is_some()
            || !crate::memory::mapping_lease::root_install_allowed(&lifecycle, entry.cr3_phys)
        {
            return Err(ProcError::Busy);
        }
        // MappingLease incarnation and the execution gate are universal root
        // identity, not lease-dependent metadata. Publish both while Proc is
        // still unreachable; the following Proc publication is infallible.
        let identity = mapping_lease_identity(entry).ok_or(ProcError::Busy)?;
        registration.prepare_root_member_publication()?;
        if crate::memory::mapping_lease::attach_shared_clone_pid(&lifecycle, pid, identity, source)
            .is_err()
        {
            return Err(ProcError::Busy);
        }
        let registration = self
            .registration
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let runtime_claims = self
            .runtime_claims
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let cap_table_claim = self
            .cap_table_claim
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        runtime_claims.transfer_to_registration_publication_infallible(cap_table_claim);
        let (published_pid, address_pin) = registration.publish_shared_creating_infallible();
        if published_pid != pid
            || address_pin.pid() != pid
            || address_pin.root() != entry.cr3_phys
            || !address_pin.revalidate()
            || !crate::sched::execution_retirement::creation_admission_matches_exact(
                pid,
                abi::proc::ENV_CREATION_PHASE_CREATING,
            )
        {
            core::mem::forget(address_pin);
            proc_group_exit_preclaimed_fail_stop();
        }
        self.state = FreshProcAddressSpaceStateV1::PublishedOwned;
        Ok(FreshProcAddressSpacePublishedOwnedV1 {
            pid,
            shared_gate: Some(gate),
            expected_entry: entry,
            address_pin: Some(address_pin),
            state: FreshProcAddressSpaceStateV1::PublishedOwned,
            active: true,
        })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn rollback_unstaged_aarch_initial_generation_infallible(
    mut build: FreshProcAddressSpaceBuildV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
) {
    let page_tables = build
        .unpublished_user_tables_mut()
        .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
    memory.rollback_before_selector_infallible(page_tables);
    drop(build);
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn rollback_split_aarch_initial_generation_infallible(
    mut build: FreshProcAddressSpaceBuildV1,
    mut page_tables: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    bootinfo: crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
) {
    memory.rollback_before_selector_infallible(&mut page_tables);
    if let Err((_error, bootinfo)) = page_tables.reattach_bootinfo_seal_owner(bootinfo) {
        core::mem::forget(bootinfo);
        core::mem::forget(page_tables);
        core::mem::forget(build);
        proc_group_exit_preclaimed_fail_stop();
    }
    let registration = build
        .registration
        .as_mut()
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    if let Err((_error, page_tables)) = registration.attach_unpublished_user_tables(page_tables) {
        core::mem::forget(page_tables);
        core::mem::forget(build);
        proc_group_exit_preclaimed_fail_stop();
    }
    drop(build);
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn rollback_aarch_staged_initial_generation_infallible(
    staged: crate::proc::unpublished_generation::UnpublishedProcessGenerationV1<
        AarchInitialGenerationResourceOwnersV1,
    >,
) {
    let identity = staged.identity();
    let prepared = staged
        .prepare_rollback_before_cas(identity)
        .unwrap_or_else(|(_, staged)| {
            core::mem::forget(staged);
            proc_group_exit_preclaimed_fail_stop();
        });
    let _receipt = prepared.finish_fully_rolled_back(|resources, receipt_identity| {
        let resources = resources.unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if resources.identity() != receipt_identity {
            core::mem::forget(resources);
            proc_group_exit_preclaimed_fail_stop();
        }
        resources.rollback_before_selector_infallible()
    });
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn rollback_aarch_prepared_initial_generation_cohort_infallible(
    cohort: crate::proc::unpublished_generation::PreparedExecutionGenerationCohortV1<
        AarchInitialGenerationResourceOwnersV1,
        crate::proc::unpublished_generation::NoEndpointSetCohortCustodyV1<1>,
        1,
    >,
) {
    let commit_identity = cohort.commit_identity();
    let _receipt = cohort
        .rollback_all_before_cas(commit_identity, |[resources], auxiliary, [identity]| {
            drop(auxiliary);
            if resources.identity() != identity {
                core::mem::forget(resources);
                proc_group_exit_preclaimed_fail_stop();
            }
            [resources.rollback_before_selector_infallible()]
        })
        .unwrap_or_else(|(_, cohort)| {
            core::mem::forget(cohort);
            proc_group_exit_preclaimed_fail_stop();
        });
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn record_fork_publication_rejection(
    attempt: Option<&mut crate::memory::proc_mem::fork_rejection::Attempt<'_>>,
    site: abi::fork_rejection::Site,
    error: &ProcError,
) {
    use crate::memory::proc_mem::ProcMemTeardownError;
    let Some(attempt) = attempt else {
        return;
    };
    let raw = match error {
        ProcError::InvalidPid => 1,
        ProcError::ReservedPid => 2,
        ProcError::TableFull => 3,
        ProcError::Busy => 4,
        ProcError::Teardown(error) => match error {
            ProcMemTeardownError::InvalidPid => 5,
            ProcMemTeardownError::WrongRoot => 6,
            ProcMemTeardownError::SharedRootOwnership => 7,
            ProcMemTeardownError::BackingResourceTransactionRequired => 8,
            ProcMemTeardownError::ContextUnavailable => 9,
            ProcMemTeardownError::LeaseBusy => 10,
            ProcMemTeardownError::PreflightFailed => 11,
            ProcMemTeardownError::MutationFailed => 12,
            ProcMemTeardownError::ReclaimFailed => 13,
            ProcMemTeardownError::RollbackFailed => 14,
        },
    };
    attempt.reject(
        site,
        abi::fork_rejection::Domain::Proc,
        raw,
        abi::errno::EBUSY,
        abi::fork_rejection::Context::NONE,
    );
}
#[cfg(any(test, kagiroi_linux_personality_active))]
fn record_fork_publication_unprojected(
    attempt: Option<&mut crate::memory::proc_mem::fork_rejection::Attempt<'_>>,
    site: abi::fork_rejection::Site,
) {
    if let Some(attempt) = attempt {
        attempt.reject(
            site,
            abi::fork_rejection::Domain::UnprojectedTyped,
            0,
            abi::errno::EBUSY,
            abi::fork_rejection::Context::NONE,
        );
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Publish one fresh AArch64 generation through the common exact selector.
///
/// Every architecture-local registry entry is materialized while the common
/// selector is still closed. The selector CAS is the sole visibility frontier;
/// the successful suffix only moves typed custody into the stable runtime
/// resident and returns the still-creation-closed Proc owner.
pub(crate) fn publish_fresh_proc_address_space_generation_exact(
    build: FreshProcAddressSpaceBuildV1,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
    mut fork_attempt: Option<&mut crate::memory::proc_mem::fork_rejection::Attempt<'_>>,
) -> Result<FreshProcAddressSpacePublishedOwnedV1, ProcError> {
    let Some(identity) = build.unpublished_generation_identity() else {
        record_fork_publication_unprojected(
            fork_attempt.as_deref_mut(),
            abi::fork_rejection::Site::PublishIdentity,
        );
        rollback_unstaged_aarch_initial_generation_infallible(build, memory);
        return Err(ProcError::Busy);
    };
    if memory.identity() != identity || !memory.revalidate_prepared_exact() {
        record_fork_publication_unprojected(
            fork_attempt.as_deref_mut(),
            abi::fork_rejection::Site::PublishPrepared,
        );
        rollback_unstaged_aarch_initial_generation_infallible(build, memory);
        return Err(ProcError::Busy);
    }
    let entry = build
        .registration
        .as_ref()
        .map(ProcTableRegistrationReservationV1::entry)
        .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    let address_space_identity =
        mapping_lease_identity(entry).unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
    let (mut build, runtime_claims, cap_table_claim, bootinfo) =
        match build.into_unpublished_generation_owner_parts() {
            Ok(parts) => parts,
            Err((_error, build)) => {
                record_fork_publication_unprojected(
                    fork_attempt.as_deref_mut(),
                    abi::fork_rejection::Site::PublishOwners,
                );
                rollback_unstaged_aarch_initial_generation_infallible(build, memory);
                return Err(ProcError::Busy);
            }
        };
    let page_tables = match build.take_unpublished_user_tables_for_cohort() {
        Ok(page_tables) => page_tables,
        Err(_) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishTables,
            );
            drop(runtime_claims);
            drop(cap_table_claim);
            let bootinfo = match build.reattach_bootinfo_seal_owner(bootinfo) {
                Ok(()) => {
                    rollback_unstaged_aarch_initial_generation_infallible(build, memory);
                    return Err(ProcError::Busy);
                }
                Err((_error, bootinfo)) => bootinfo,
            };
            core::mem::forget(bootinfo);
            core::mem::forget(build);
            core::mem::forget(memory);
            proc_group_exit_preclaimed_fail_stop();
        }
    };
    let runtime = match AarchRuntimeGenerationCohortCustodiesV1::bind_exact(
        runtime_claims,
        cap_table_claim,
        identity,
    ) {
        Ok(runtime) => runtime,
        Err(error) => {
            record_fork_publication_rejection(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishRuntime,
                &error,
            );
            rollback_split_aarch_initial_generation_infallible(
                build,
                page_tables,
                bootinfo,
                memory,
            );
            return Err(error);
        }
    };
    let (address_identity, creation_admission) =
        match build.bind_registration_cohort_exact(identity) {
            Ok(custodies) => custodies,
            Err(error) => {
                record_fork_publication_rejection(
                    fork_attempt.as_deref_mut(),
                    abi::fork_rejection::Site::PublishRegistration,
                    &error,
                );
                drop(runtime);
                rollback_split_aarch_initial_generation_infallible(
                    build,
                    page_tables,
                    bootinfo,
                    memory,
                );
                return Err(error);
            }
        };
    let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
    let mapping_prepared = match crate::memory::mapping_lease::prepare_unpublished_pid_attach_exact(
        &lifecycle,
        identity,
        address_space_identity,
    ) {
        Ok(mapping) => mapping,
        Err(_) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishMapping,
            );
            drop(lifecycle);
            drop(creation_admission);
            drop(address_identity);
            drop(runtime);
            rollback_split_aarch_initial_generation_infallible(
                build,
                page_tables,
                bootinfo,
                memory,
            );
            return Err(ProcError::Busy);
        }
    };
    let execution_user_access =
        match crate::sched::prepare_unpublished_execution_user_access_root_registration_exact(
            identity,
            mapping_prepared.address_space_incarnation(),
        ) {
            Ok(gate) => gate,
            Err(()) => {
                record_fork_publication_unprojected(
                    fork_attempt.as_deref_mut(),
                    abi::fork_rejection::Site::PublishAccess,
                );
                drop(lifecycle);
                drop(mapping_prepared);
                drop(creation_admission);
                drop(address_identity);
                drop(runtime);
                rollback_split_aarch_initial_generation_infallible(
                    build,
                    page_tables,
                    bootinfo,
                    memory,
                );
                return Err(ProcError::Busy);
            }
        };
    drop(lifecycle);
    let Some(runtime_reservation) =
        AarchInitialGenerationRuntimeCustodyReservationV1::prepare_exact(identity)
    else {
        record_fork_publication_unprojected(
            fork_attempt.as_deref_mut(),
            abi::fork_rejection::Site::PublishReservation,
        );
        drop(mapping_prepared);
        drop(execution_user_access);
        drop(creation_admission);
        drop(address_identity);
        drop(runtime);
        rollback_split_aarch_initial_generation_infallible(build, page_tables, bootinfo, memory);
        return Err(ProcError::Busy);
    };
    let resources = AarchInitialGenerationResourceOwnersV1::prepared(
        identity,
        build,
        page_tables,
        bootinfo,
        memory,
        runtime,
        address_identity,
        creation_admission,
        mapping_prepared,
        execution_user_access,
        runtime_reservation,
    );
    let reservation =
        crate::proc::unpublished_generation::UnpublishedProcessGenerationV1::reserve(identity);
    let staged = match reservation.stage_exact_resources::<1, _>(identity, resources) {
        Ok(staged) => staged,
        Err((_error, reservation, resources)) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishStage,
            );
            let _resource_receipt = resources.rollback_before_selector_infallible();
            let rollback = reservation
                .prepare_rollback_before_cas(identity)
                .unwrap_or_else(|(_, reservation)| {
                    core::mem::forget(reservation);
                    proc_group_exit_preclaimed_fail_stop();
                });
            let _receipt = rollback.finish_fully_rolled_back(|resources, receipt_identity| {
                if resources.is_some() || receipt_identity != identity {
                    proc_group_exit_preclaimed_fail_stop();
                }
                crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                    receipt_identity,
                    0,
                    true,
                )
            });
            return Err(ProcError::Busy);
        }
    };
    let Some(auxiliary) =
        crate::proc::unpublished_generation::NoEndpointSetCohortCustodyV1::<1>::prepare_exact([
            identity,
        ])
    else {
        record_fork_publication_unprojected(
            fork_attempt.as_deref_mut(),
            abi::fork_rejection::Site::PublishAuxiliary,
        );
        rollback_aarch_staged_initial_generation_infallible(staged);
        return Err(ProcError::Busy);
    };
    let selector = match prepare_aarch_execution_generation_selector_v1(identity.full_pid()) {
        Ok(selector) => selector,
        Err(_) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishSelector,
            );
            drop(auxiliary);
            rollback_aarch_staged_initial_generation_infallible(staged);
            return Err(ProcError::Busy);
        }
    };
    let cohort = match crate::proc::unpublished_generation::prepare_generation_cohort_commit_exact(
        [staged],
        [identity],
        auxiliary,
        selector,
    ) {
        Ok(cohort) => cohort,
        Err((_error, [staged], auxiliary, selector)) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishCohort,
            );
            drop(auxiliary);
            drop(selector);
            rollback_aarch_staged_initial_generation_infallible(staged);
            return Err(ProcError::Busy);
        }
    };
    let commit_identity = cohort.commit_identity();
    let post_cas = match cohort.commit_with_materializer(
        commit_identity,
        |[resources], _auxiliary, materializer_commit| {
            if materializer_commit != commit_identity || resources.identity() != identity {
                proc_group_exit_preclaimed_fail_stop();
            }
            resources.materialize_hidden_before_selector_cas_infallible();
        },
    ) {
        Ok(post_cas) => post_cas,
        Err((_error, cohort)) => {
            record_fork_publication_unprojected(
                fork_attempt.as_deref_mut(),
                abi::fork_rejection::Site::PublishCommit,
            );
            rollback_aarch_prepared_initial_generation_cohort_infallible(cohort);
            return Err(ProcError::Busy);
        }
    };
    let published = post_cas;
    let commit_receipt = match published.commit_receipt_exact().filter(|receipt| {
        receipt.integrity_is_exact()
            && receipt.commit_identity() == commit_identity
            && receipt.admissions()[0].identity() == identity
            && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                receipt.selector_identity(),
                receipt.commit_identity(),
            ) == Some(*receipt)
    }) {
        Some(receipt) => receipt,
        None => {
            core::mem::forget(published);
            proc_group_exit_preclaimed_fail_stop();
        }
    };
    let ([resources], auxiliary, retirement_authority) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|(_, published)| {
            core::mem::forget(published);
            proc_group_exit_preclaimed_fail_stop();
        });
    drop(auxiliary);
    Ok(resources.finish_runtime_handoff_infallible(commit_receipt, retirement_authority))
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for FreshProcAddressSpaceBuildV1 {
    fn drop(&mut self) {
        drop(self.cap_table_claim.take());
        drop(self.runtime_claims.take());
        drop(self.registration.take());
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Published Proc/address ownership with execution admission still closed.
/// This value is the only authority that may either abort the exact generation
/// or perform the final `CREATING -> COMMITTED` admission transition.
#[must_use = "published fresh Proc ownership must become runnable or abort exactly"]
pub(crate) struct FreshProcAddressSpacePublishedOwnedV1 {
    pid: u32,
    // Keep the exact attach authority with the still-closed child, including
    // failures between attachment and construction of the clone plan.
    shared_gate: Option<crate::sched::SharedCloneRoot>,
    expected_entry: ProcEntry,
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    state: FreshProcAddressSpaceStateV1,
    active: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl FreshProcAddressSpacePublishedOwnedV1 {
    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    /// Descriptive borrow while this exact fresh-child owner still retains its
    /// address pin. It does not mint a replacement or generation owner.
    #[cfg(not(test))]
    pub(crate) fn clone_timing_identity(
        &self,
    ) -> Option<abi::image_replacement_timing::CloneChildIdentity> {
        use crate::proc::unpublished_generation::ExecutionGenerationRetirementIdentityPinV1;
        if !self.active || self.state != FreshProcAddressSpaceStateV1::PublishedOwned {
            return None;
        }
        let pin = self.address_pin.as_ref()?;
        let root_generation = pin.execution_generation_root_generation();
        (pin.pid() == self.pid
            && pin.root() == self.expected_entry.cr3_phys
            && root_generation != 0)
            .then_some(abi::image_replacement_timing::CloneChildIdentity {
                full_pid: self.pid,
                root: pin.root(),
                root_generation,
                address_revision: pin.address_revision(),
            })
    }

    pub(crate) fn revalidate_building(&self) -> bool {
        self.active
            && self.state == FreshProcAddressSpaceStateV1::PublishedOwned
            && self.expected_entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
            && self.address_pin.as_ref().is_some_and(|pin| {
                pin.pid() == self.pid
                    && pin.root() == self.expected_entry.cr3_phys
                    && pin.address_revision() != 0
                    && pin.revalidate()
            })
            && PROC_TABLE
                .lock()
                .get_opt(self.pid)
                .is_some_and(|entry| entry == self.expected_entry)
            && crate::sched::execution_retirement::creation_admission_matches_exact(
                self.pid,
                abi::proc::ENV_CREATION_PHASE_CREATING,
            )
    }

    fn release_address_pin_infallible(&mut self) {
        let pin = self
            .address_pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        if let Err(pin) = pin.release_exact() {
            core::mem::forget(pin);
            self.active = false;
            proc_group_exit_preclaimed_fail_stop();
        }
    }

    pub(crate) fn publish_runnable_infallible(
        mut self,
        admission: &crate::sched::execution_lifecycle::ExecutionLifecycleCloneAdmissionV1,
    ) -> u32 {
        if !self.revalidate_building()
            || !self
                .state
                .allows_transition_to(FreshProcAddressSpaceStateV1::Runnable)
        {
            if let Some(pin) = self.address_pin.take() {
                core::mem::forget(pin);
            }
            self.active = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        if let Some(gate) = self.shared_gate.take() {
            gate.commit_admitted(admission);
        }
        if publish_committed_creation_phase(
            self.pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            |table| table.publish_fresh_address_space_runnable(self.pid, self.expected_entry),
        )
        .is_err()
        {
            if let Some(pin) = self.address_pin.take() {
                core::mem::forget(pin);
            }
            self.active = false;
            proc_group_exit_preclaimed_fail_stop();
        }
        self.release_address_pin_infallible();
        self.state = FreshProcAddressSpaceStateV1::Runnable;
        self.active = false;
        self.pid
    }

    pub(crate) fn abort_infallible(mut self) {
        if !self.revalidate_building() {
            let evidence =
                fresh_proc_abort_invariant(self.pid, self.expected_entry.cr3_phys, 0, 0, 1, 0);
            if let Some(pin) = self.address_pin.take() {
                core::mem::forget(pin);
            }
            self.active = false;
            evidence.stop(abi::stop_record::StopClass::Invariant);
        }
        let pin = self
            .address_pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let (generation, lifecycle) = match prepare_pid_runtime_generation_retirement_from_exact_pin(
            self.pid,
            self.expected_entry,
            pin,
            self.shared_gate.as_ref(),
        ) {
            Ok(prepared) => prepared,
            Err(evidence) => {
                self.active = false;
                evidence.stop(abi::stop_record::StopClass::Invariant);
            }
        };
        self.active = false;
        if release_transaction_with_prepared_generation(self.pid, false, lifecycle, generation)
            .is_err()
        {
            fresh_proc_abort_invariant(self.pid, self.expected_entry.cr3_phys, 0, 0, 7, 0)
                .stop(abi::stop_record::StopClass::Invariant);
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for FreshProcAddressSpacePublishedOwnedV1 {
    fn drop(&mut self) {
        if self.active {
            if let Some(pin) = self.address_pin.take() {
                core::mem::forget(pin);
            }
            proc_group_exit_preclaimed_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn reserve_fresh_proc_address_space_build_inner(
    entry: ProcEntry,
    custody: FreshProcAddressSpaceCustodyV1,
    unpublished: Option<crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1>,
    clone_child: Option<ProcCloneChildPidReservationV1<'static>>,
) -> Result<FreshProcAddressSpaceBuildV1, ProcError> {
    if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_CREATING
        || entry.cr3_phys == 0
        || entry.l2_low_phys == 0
        || entry.l2_userhi_phys == 0
        || entry.l2_userhi13_phys == 0
        || entry.l2_private_phys.contains(&0)
        || entry.creation_creator_pid != 0
        || entry.creation_abort_res_id != 0
        || entry.creation_abort_generation != 0
        || entry.creation_root != 0
    {
        if let Some(unpublished) = unpublished {
            reclaim_unpublished_user_page_tables_or_fail_stop(unpublished);
        }
        return Err(ProcError::InvalidPid);
    }
    let mut state = FreshProcAddressSpaceStateV1::ReservedClosed;
    let registration = match clone_child {
        Some(clone_child) => clone_child.adopt(entry),
        None => reserve_proc_table_alloc_registration_with_entry(&PROC_TABLE, entry),
    };
    let mut registration = match registration {
        Ok(registration) => registration,
        Err(error) => {
            if let Some(unpublished) = unpublished {
                reclaim_unpublished_user_page_tables_or_fail_stop(unpublished);
            }
            return Err(error);
        }
    };
    match (custody, unpublished) {
        (FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy, Some(unpublished)) => {
            let tables = unpublished.tables();
            if entry.cr3_phys != tables.l0_phys
                || entry.l2_low_phys != tables.l2_low_phys
                || entry.l2_userhi_phys != tables.l2_userhi_phys
                || entry.l2_userhi13_phys != tables.l2_userhi13_phys
                || entry.l2_private_phys != tables.l2_private_phys
            {
                registration.abort();
                reclaim_unpublished_user_page_tables_or_fail_stop(unpublished);
                return Err(ProcError::Busy);
            }
            if let Err((error, unpublished)) =
                registration.attach_unpublished_user_tables(unpublished)
            {
                registration.abort();
                reclaim_unpublished_user_page_tables_or_fail_stop(unpublished);
                return Err(error);
            }
        }
        (FreshProcAddressSpaceCustodyV1::SharedPublishedHierarchy, None) => {
            if !registration.root_membership.has_custody() {
                registration.abort();
                return Err(ProcError::Busy);
            }
        }
        (_, Some(unpublished)) => {
            registration.abort();
            reclaim_unpublished_user_page_tables_or_fail_stop(unpublished);
            return Err(ProcError::InvalidPid);
        }
        (_, None) => {
            registration.abort();
            return Err(ProcError::InvalidPid);
        }
    }
    if !state.allows_transition_to(FreshProcAddressSpaceStateV1::BuildingUnpublished) {
        proc_group_exit_preclaimed_fail_stop();
    }
    state = FreshProcAddressSpaceStateV1::BuildingUnpublished;
    let pid = registration.pid();
    let (runtime_claims, cap_table_claim) = match claim_pid_runtime_generation_domains_owned(pid) {
        Ok(claims) => claims,
        Err(error) => {
            registration.abort();
            return Err(error);
        }
    };
    Ok(FreshProcAddressSpaceBuildV1 {
        registration: Some(registration),
        runtime_claims: Some(runtime_claims),
        cap_table_claim: Some(cap_table_claim),
        custody,
        state,
    })
}

#[cfg(test)]
pub(crate) fn reserve_fresh_proc_address_space_build(
    entry: ProcEntry,
    unpublished: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<FreshProcAddressSpaceBuildV1, ProcError> {
    reserve_fresh_proc_address_space_build_inner(
        entry,
        FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy,
        Some(unpublished),
        None,
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Copy-on-write clone child: the exact PID captured with the parent becomes
/// the owner of the unpublished hierarchy.
pub(crate) fn reserve_fresh_proc_address_space_build_for_clone_child(
    clone_child: ProcCloneChildPidReservationV1<'static>,
    entry: ProcEntry,
    unpublished: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<FreshProcAddressSpaceBuildV1, ProcError> {
    reserve_fresh_proc_address_space_build_inner(
        entry,
        FreshProcAddressSpaceCustodyV1::ExactUnpublishedHierarchy,
        Some(unpublished),
        Some(clone_child),
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Shared-root clone child (same group or vfork): the exact PID captured
/// with the parent joins the pinned source root.
pub(crate) fn reserve_shared_proc_address_space_build_for_clone_child(
    clone_child: ProcCloneChildPidReservationV1<'static>,
    entry: ProcEntry,
    source: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
) -> Result<FreshProcAddressSpaceBuildV1, ProcError> {
    let source_entry = PROC_TABLE
        .lock()
        .get_opt(source.pid())
        .ok_or(ProcError::Busy)?;
    let (root, incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(source.pid())
            .filter(|(root, incarnation)| *root == source.root() && *incarnation != 0)
            .ok_or(ProcError::Busy)?;
    if !source.revalidate()
        || root != entry.cr3_phys
        || source_entry.cr3_phys != root
        || source_entry.l2_low_phys != entry.l2_low_phys
        || source_entry.l2_userhi_phys != entry.l2_userhi_phys
        || source_entry.l2_userhi13_phys != entry.l2_userhi13_phys
        || source_entry.l2_private_phys != entry.l2_private_phys
    {
        return Err(ProcError::Busy);
    }
    let building = reserve_fresh_proc_address_space_build_inner(
        entry,
        FreshProcAddressSpaceCustodyV1::SharedPublishedHierarchy,
        None,
        Some(clone_child),
    )?;
    let registration = building.registration.as_ref().ok_or(ProcError::Busy)?;
    if !source.revalidate()
        || !registration
            .root_membership
            .pending_for(registration.pid(), root, incarnation)
    {
        return Err(ProcError::Busy);
    }
    Ok(building)
}

pub(crate) struct ProcReleaseWithQuarantineReceiptV1 {
    teardown: crate::memory::proc_mem::ProcMemTeardownReceipt,
    retired_quarantine: Option<abi::execution_creation::ExecutionCreationQuarantineV1>,
}

impl ProcReleaseWithQuarantineReceiptV1 {
    pub(crate) const fn teardown(&self) -> crate::memory::proc_mem::ProcMemTeardownReceipt {
        self.teardown
    }

    pub(crate) fn retired_binding(
        &self,
    ) -> Option<abi::execution_creation::ExecutionCreationBindingV1> {
        self.retired_quarantine.map(|record| record.binding)
    }
}

fn release_transaction_with_quarantine_receipt(
    pid: u32,
    allow_reserved: bool,
) -> Result<ProcReleaseWithQuarantineReceiptV1, ProcError> {
    // ExecutionUserAccess writer is the outermost root authority. Preparation
    // takes the MappingLease lifecycle custody only after it excludes this
    // root's EL0/usercopy readers, and before any terminal guard.
    let (generation, lifecycle) = prepare_pid_runtime_generation_retirement(pid)?;
    release_transaction_with_prepared_generation(pid, allow_reserved, lifecycle, generation)
}

fn release_transaction_with_prepared_generation(
    pid: u32,
    allow_reserved: bool,
    lifecycle: crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
    generation: PidRuntimeGenerationRetirementV1,
) -> Result<ProcReleaseWithQuarantineReceiptV1, ProcError> {
    release_prepared_with_reconcile_owner(pid, allow_reserved, lifecycle, generation, None)
}

/// The retained bootstrap owner alone verifies absence, retires the sealed
/// record and publishes the ACK. Generic teardown must leave it intact.
pub(crate) fn release_reconciling_bootstrap(
    owner: &crate::proc::initial_image::BootstrapInitialImageDeliveryAfterPinReleaseV1,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, ProcError> {
    let pid = owner.target_pid();
    let (generation, lifecycle) = prepare_pid_runtime_generation_retirement(pid)?;
    release_prepared_with_reconcile_owner(pid, true, lifecycle, generation, Some(owner))
        .map(|receipt| receipt.teardown())
}

fn release_prepared_with_reconcile_owner(
    pid: u32,
    allow_reserved: bool,
    lifecycle: crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
    mut generation: PidRuntimeGenerationRetirementV1,
    bootstrap: Option<&crate::proc::initial_image::BootstrapInitialImageDeliveryAfterPinReleaseV1>,
) -> Result<ProcReleaseWithQuarantineReceiptV1, ProcError> {
    match release_transaction_guarded(pid, allow_reserved, &lifecycle, &mut generation) {
        Ok(receipt) => {
            drop(lifecycle);
            generation.release_execution_user_access_exclusive_infallible();
            let creator_notification = generation.take_creator_notification_infallible();
            generation.commit_infallible();
            let retired_quarantine = match bootstrap {
                None => crate::proc::initial_image::retire_quarantine_after_target_teardown(pid)
                    .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop()),
                Some(owner)
                    if allow_reserved && owner.target_pid() == pid && is_reserved_pid(pid) =>
                {
                    None
                }
                Some(_) => proc_group_exit_preclaimed_fail_stop(),
            };
            // No lifecycle, Proc or teardown lock remains held here.
            creator_notification.notify();
            Ok(ProcReleaseWithQuarantineReceiptV1 {
                teardown: receipt,
                retired_quarantine,
            })
        }
        Err(error) => {
            drop(lifecycle);
            if generation.must_fail_closed_on_release_error() {
                generation.fail_stop_preserving_preclaimed_release();
            }
            if PROC_TABLE.lock().get_opt(pid).is_none() {
                generation.fail_stop_preserving_preclaimed_release();
            }
            generation.abort();
            Err(error)
        }
    }
}

fn release_transaction(
    pid: u32,
    allow_reserved: bool,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, ProcError> {
    release_transaction_with_quarantine_receipt(pid, allow_reserved)
        .map(|receipt| receipt.teardown())
}

fn release_transaction_guarded(
    pid: u32,
    allow_reserved: bool,
    lifecycle: &crate::memory::mapping_lease::AddressSpaceLifecycleGuard,
    runtime_retirement: &mut PidRuntimeGenerationRetirementV1,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, ProcError> {
    if is_reserved_pid(pid) && !allow_reserved {
        return Err(ProcError::ReservedPid);
    }
    let (entry, owner_count) = runtime_retirement
        .current_entry_and_root_owner_count_exact()
        .ok_or(ProcError::InvalidPid)?;
    let root = entry.cr3_phys;
    if runtime_retirement.initial_generation.is_some() && owner_count != 1 {
        return Err(ProcError::Busy);
    }
    if root == 0 {
        let receipt =
            crate::memory::proc_mem::release_rootless_member(pid).map_err(ProcError::Teardown)?;
        runtime_retirement.commit_execution_lifecycle_and_preoffer_infallible();
        if PROC_TABLE
            .lock()
            .release_light_allow_reserved(pid, allow_reserved, runtime_retirement)
            .is_err()
        {
            proc_group_exit_preclaimed_fail_stop();
        }
        runtime_retirement.finalize_proc_table_release();
        return Ok(receipt);
    }
    if owner_count == 0 {
        return Err(ProcError::InvalidPid);
    }
    if owner_count > 1 {
        let teardown = runtime_retirement.begin_address_space_teardown_exact(
            lifecycle,
            abi::mapping_lease::MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
            false,
        )?;
        let receipt =
            crate::memory::proc_mem::release_shared_root_member_without_backing_resource_transfer(
                pid, root,
            )
            .map_err(ProcError::Teardown)?;
        runtime_retirement.commit_execution_lifecycle_and_preoffer_infallible();
        if let Err(error) =
            PROC_TABLE
                .lock()
                .release_light_allow_reserved(pid, allow_reserved, runtime_retirement)
        {
            let _ = (receipt, error);
            proc_group_exit_preclaimed_fail_stop();
        }
        runtime_retirement.finalize_proc_table_release();
        drop(teardown);
        return Ok(receipt);
    }

    // The lifecycle guard and exact Proc release reservation above select
    // the actual last-owner disposition. Nonlast rollback returned earlier.
    // Reserve against pending introductions before any export/PTE effect.
    if runtime_retirement.initial_generation.is_none() {
        if runtime_retirement.root_member_retirement.is_some() {
            return Err(ProcError::Busy);
        }
        runtime_retirement.root_member_retirement = Some(
            crate::memory::mapping_lease::prepare_root_member_retirement(pid, root)
                .map_err(|_| ProcError::Busy)?,
        );
    }

    if runtime_retirement.closed_image_memory.is_some()
        && (!runtime_retirement.holds_exact_release_address_writer(pid, root)
            || !runtime_retirement.proc_entry_is_current_exact(entry)
            || runtime_retirement.res_table.is_none())
    {
        return Err(ProcError::Busy);
    }
    // The export path must retain the preallocated ordinary-root inventory
    // before its first unmap. The exact Proc and execution writers, RES seals,
    // lifecycle guard and preclaimed MappingLease mirror writer exclude every
    // normal mutator through root detach. Later exact ledger/sentinel checks
    // therefore detect invariant loss; they cannot request fresh capacity or
    // reopen this generation after an export descriptor has been cleared.
    if runtime_retirement.initial_export.is_some()
        && runtime_retirement.closed_image_memory.is_none()
    {
        return Err(ProcError::Busy);
    }
    let export_teardown = if let Some(export) = runtime_retirement.initial_export.as_mut() {
        let prepared = export
            .unmap_for_root_teardown(
                lifecycle,
                runtime_retirement
                    .address_identity
                    .as_ref()
                    .ok_or(ProcError::Busy)?,
                runtime_retirement
                    .execution_creation_admission
                    .as_ref()
                    .ok_or(ProcError::Busy)?,
                runtime_retirement
                    .res_table
                    .as_ref()
                    .ok_or(ProcError::Busy)?,
                runtime_retirement
                    .event_tx
                    .as_ref()
                    .ok_or(ProcError::Busy)?,
            )
            .map_err(|_| ProcError::Busy)?;
        runtime_retirement.initial_export_terminal = true;
        runtime_retirement
            .initial_export
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .retain_terminal_infallible();
        Some(prepared)
    } else {
        None
    };
    let teardown = if let Some(prepared) = export_teardown {
        crate::memory::mapping_lease::begin_initial_image_export_teardown(lifecycle, prepared)
            .unwrap_or_else(|(_error, prepared)| {
                core::mem::forget(prepared);
                proc_group_exit_preclaimed_fail_stop()
            })
    } else {
        runtime_retirement.begin_address_space_teardown_exact(
            lifecycle,
            abi::mapping_lease::MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
            true,
        )?
    };
    let receipt = if let Some(memory) = runtime_retirement.closed_image_memory.take() {
        let resources = runtime_retirement
            .res_table
            .as_ref()
            .ok_or(ProcError::Busy)?;
        let (receipt, detached) = memory
            .detach(&teardown, resources)
            .map_err(ProcError::Teardown)?;
        runtime_retirement.detached_image_memory = Some(detached);
        receipt
    } else {
        let context =
            PidRuntimeReleaseAddressSpaceContextV1::capture(runtime_retirement, pid, entry).ok_or(
                ProcError::Teardown(
                    crate::memory::proc_mem::ProcMemTeardownError::ContextUnavailable,
                ),
            )?;
        let reclaim_plan = unsafe {
            crate::arch::aarch64::paging::preflight_reclaim_user_tables_and_bootinfo_in_context(
                context.context(),
                &teardown,
            )
        }
        .map_err(|_| {
            ProcError::Teardown(crate::memory::proc_mem::ProcMemTeardownError::PreflightFailed)
        })?;
        let receipt = crate::memory::proc_mem::teardown_last_root_owner_without_backing_resources(
            pid,
            root,
            context.context(),
            &teardown,
            reclaim_plan,
        )
        .map_err(ProcError::Teardown)?;
        // The exclusive address writer covers every raw descriptor traversal and
        // the complete reclaim transaction. Drop the borrowed view before
        // ProcTable publishes identity release; writer custody itself remains in
        // `runtime_retirement` through the slot-clear frontier.
        drop(context);
        receipt
    };
    runtime_retirement.commit_execution_lifecycle_and_preoffer_infallible();
    if PROC_TABLE
        .lock()
        .release_light_allow_reserved(pid, allow_reserved, runtime_retirement)
        .is_err()
    {
        // Paging and ProcMem have crossed their irreversible frontier. The
        // pre-armed exact ProcTable reservation makes this unreachable under
        // normal execution; reopening scheduler/IRQ admission here would make
        // reclaimed ring addresses reachable, so invariant loss is fail-stop.
        proc_group_exit_preclaimed_fail_stop();
    }
    runtime_retirement.finalize_proc_table_release();
    let completed =
        crate::memory::mapping_lease::complete_address_space_retirement_guarded(teardown);
    let Some(completion) = completed else {
        // The lifecycle/pre-offer cohort and ProcTable identity have already
        // crossed their irreversible frontier. A missing MappingLease
        // completion ACK is therefore invariant loss, not a recoverable
        // Result that may reopen execution admission.
        proc_group_exit_preclaimed_fail_stop();
    };
    let address_space_incarnation = completion.incarnation();
    if runtime_retirement.detached_image_memory.is_some() {
        runtime_retirement.closed_image_mapping_completion = Some(completion);
    }
    runtime_retirement
        .record_execution_user_access_unregister_infallible(address_space_incarnation);
    Ok(receipt)
}

pub fn release_with_teardown_receipt(
    pid: u32,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, ProcError> {
    release_transaction(pid, false)
}

pub(crate) fn release_with_quarantine_receipt(
    pid: u32,
) -> Result<ProcReleaseWithQuarantineReceiptV1, ProcError> {
    release_transaction_with_quarantine_receipt(pid, false)
}

pub fn release_reserved_bootstrap_failed_with_teardown_receipt(
    pid: u32,
) -> Result<crate::memory::proc_mem::ProcMemTeardownReceipt, ProcError> {
    release_transaction(pid, true)
}

fn transition_closed_creation_phase<F>(
    pid: u32,
    previous_phase: u8,
    next_phase: u8,
    mutate: F,
) -> Result<(), ProcError>
where
    F: FnOnce(&mut ProcTable) -> Result<(), ProcError>,
{
    let mut table = PROC_TABLE.lock();
    let transition = crate::sched::execution_retirement::transition_creation_phase(
        pid,
        previous_phase,
        next_phase,
    )
    .map_err(|_| ProcError::Busy)?;
    let result = mutate(&mut table);
    if result.is_ok() {
        transition.commit();
    }
    result
}

fn transition_prepared_bootstrap_creation_phase<F>(
    pid: u32,
    destination: crate::sched::execution_retirement::PreparedBootstrapCloseV1,
    mutate: F,
) -> Result<(), ProcError>
where
    F: FnOnce(&mut ProcTable) -> Result<(), ProcError>,
{
    let mut table = PROC_TABLE.lock();
    let transition =
        crate::sched::execution_retirement::close_delivered_bootstrap_prepared_phase_v1(
            pid,
            destination,
        )
        .map_err(|_| ProcError::Busy)?;
    let result = mutate(&mut table);
    if result.is_ok() {
        transition.commit();
    }
    result
}

pub(crate) fn reserve_prepared_bootstrap_creation_commit(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
) -> Result<(), ProcError> {
    transition_prepared_bootstrap_creation_phase(
        pid,
        crate::sched::execution_retirement::PreparedBootstrapCloseV1::Commit,
        |table| {
            table.reserve_creation_commit(pid, creator_pid, abort_res_id, abort_generation, root)
        },
    )
}

pub(crate) fn reserve_prepared_bootstrap_creation_abort(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
) -> Result<(), ProcError> {
    transition_prepared_bootstrap_creation_phase(
        pid,
        crate::sched::execution_retirement::PreparedBootstrapCloseV1::Abort,
        |table| {
            table.reserve_creation_abort(pid, creator_pid, abort_res_id, abort_generation, root)
        },
    )
}

fn transition_creation_admission_to_poisoned_infallible(
    pid: u32,
    expected_mirror_phase: u8,
) -> crate::sched::execution_retirement::ProductionExecutionCreationPhaseTransitionV1 {
    let close_committed = || {
        crate::sched::execution_retirement::close_committed_creation_phase(
            pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTED,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
    };
    if expected_mirror_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED {
        return close_committed().unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
    }
    crate::sched::execution_retirement::transition_creation_phase(
        pid,
        expected_mirror_phase,
        abi::proc::ENV_CREATION_PHASE_POISONED,
    )
    .or_else(|_| close_committed())
    .or_else(|_| {
        crate::sched::execution_retirement::transition_creation_phase(
            pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTING,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
    })
    .or_else(|_| {
        crate::sched::execution_retirement::transition_creation_phase(
            pid,
            abi::proc::ENV_CREATION_PHASE_CREATING,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
    })
    .or_else(|_| {
        crate::sched::execution_retirement::transition_creation_phase(
            pid,
            abi::proc::ENV_CREATION_PHASE_ABORTING,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
    })
    .or_else(|_| {
        crate::sched::execution_retirement::transition_creation_phase(
            pid,
            abi::proc::ENV_CREATION_PHASE_POISONED,
            abi::proc::ENV_CREATION_PHASE_POISONED,
        )
    })
    .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop())
}

fn poison_failed_committed_creation_publication(
    table: &mut ProcTable,
    pid: u32,
    expected_mirror_phase: u8,
) {
    if !table
        .get_opt(pid)
        .is_some_and(|entry| entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED)
    {
        proc_group_exit_preclaimed_fail_stop();
    }
    let transition =
        transition_creation_admission_to_poisoned_infallible(pid, expected_mirror_phase);
    table
        .poison_committed_creation_after_publication_failure(pid)
        .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
    transition.commit();
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn publish_committed_creation_phase<F>(
    pid: u32,
    previous_phase: u8,
    mutate: F,
) -> Result<(), ProcError>
where
    F: FnOnce(&mut ProcTable) -> Result<(), ProcError>,
{
    let mut table = PROC_TABLE.lock();
    let result = mutate(&mut table);
    if let Err(error) = result {
        return Err(error);
    }
    match crate::sched::execution_retirement::transition_creation_phase(
        pid,
        previous_phase,
        abi::proc::ENV_CREATION_PHASE_COMMITTED,
    ) {
        Ok(transition) => {
            transition.commit();
            Ok(())
        }
        Err(_) => {
            poison_failed_committed_creation_publication(&mut table, pid, previous_phase);
            Err(ProcError::Busy)
        }
    }
}

pub fn creation_transaction_matches(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
) -> bool {
    PROC_TABLE.lock().creation_transaction_matches(
        pid,
        creator_pid,
        abort_res_id,
        abort_generation,
        root,
    )
}

pub fn reserve_creation_abort(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
) -> Result<(), ProcError> {
    transition_closed_creation_phase(
        pid,
        abi::proc::ENV_CREATION_PHASE_CREATING,
        abi::proc::ENV_CREATION_PHASE_ABORTING,
        |table| {
            table.reserve_creation_abort(pid, creator_pid, abort_res_id, abort_generation, root)
        },
    )
}

pub fn reserve_creation_commit(
    pid: u32,
    creator_pid: u32,
    abort_res_id: u32,
    abort_generation: u16,
    root: u64,
) -> Result<(), ProcError> {
    transition_closed_creation_phase(
        pid,
        abi::proc::ENV_CREATION_PHASE_CREATING,
        abi::proc::ENV_CREATION_PHASE_COMMITTING,
        |table| {
            table.reserve_creation_commit(pid, creator_pid, abort_res_id, abort_generation, root)
        },
    )
}

/// Close a creatorless boot/reserved initial image for its one-shot commit.
///
/// This is deliberately distinct from dynamic `ExecutionCreationV1`: it
/// accepts no fabricated creator, abort resource, endpoint, nonce, or digest.
/// The caller must also hold the matching `BootstrapInitialImageSealV1`
/// owner; this transition alone never grants runnable admission.
pub(crate) fn reserve_bootstrap_initial_image_commit(pid: u32, root: u64) -> Result<(), ProcError> {
    transition_closed_creation_phase(
        pid,
        abi::proc::ENV_CREATION_PHASE_CREATING,
        abi::proc::ENV_CREATION_PHASE_COMMITTING,
        |table| table.reserve_bootstrap_initial_image_commit(pid, root),
    )
}

/// Linear suffix of an initial-image commit after the Proc entry became
/// `COMMITTED` but before execution admission may observe `COMMITTED`.
///
/// This owner contains no libOS policy and grants no scheduling authority. It
/// exists solely to make the kernel ordering explicit and fail-closed:
/// typed lifecycle custody must be consumed into a run-admission seal. Losing
/// it poisons the admission mirror first and the Proc entry second, so
/// `begin_introduction` can never observe a runnable half-commit.
#[must_use = "initial-image Proc commit suffix must publish admission or poison closed"]
pub(crate) struct InitialImageProcCommitSuffixV1 {
    pid: u32,
    active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProductionExecutionRunAdmissionBindingV1 {
    Dynamic(crate::sched::execution_lifecycle::ExecutionLifecycleCommitProjectionV1),
    DynamicLocalDirect {
        binding: abi::execution_creation::ExecutionCreationBindingV1,
        admission_generation: u64,
    },
    Bootstrap(crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1),
}

/// Prepared, non-Copy authority for the sole bounded runnable-admission
/// publication. It consumes the Proc suffix and pins the exact execution
/// admission mirror in `COMMITTING`; copied PID/root facts cannot construct it.
#[must_use = "run-admission seal must publish infallibly or poison closed on Drop"]
pub(crate) struct ProductionExecutionRunAdmissionSealV1 {
    pid: u32,
    binding: ProductionExecutionRunAdmissionBindingV1,
    pin: Option<crate::sched::execution_retirement::ProductionExecutionRunAdmissionPinV1>,
    active: bool,
}

impl ProductionExecutionRunAdmissionSealV1 {
    pub(crate) fn matches_dynamic_claim_exact<const MAILBOX: usize, const PID_SLOTS: usize>(
        &self,
        claim: &crate::sched::execution_lifecycle::ExecutionLifecycleCommitClaimV1<
            '_,
            MAILBOX,
            PID_SLOTS,
        >,
    ) -> bool {
        self.active
            && self.pid == claim.projection().target_pid
            && self.binding == ProductionExecutionRunAdmissionBindingV1::Dynamic(claim.projection())
            && self
                .pin
                .as_ref()
                .is_some_and(|pin| pin.matches_committing_exact(claim.projection().target_pid))
    }

    pub(crate) fn matches_boot_service_exact(
        &self,
        identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    ) -> bool {
        self.active
            && self.pid == identity.pid
            && self.binding == ProductionExecutionRunAdmissionBindingV1::Bootstrap(identity)
            && self
                .pin
                .as_ref()
                .is_some_and(|pin| pin.matches_committing_exact(identity.pid))
    }

    pub(crate) fn matches_local_direct_exact(
        &self,
        binding: abi::execution_creation::ExecutionCreationBindingV1,
        admission_generation: u64,
    ) -> bool {
        self.active
            && crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
                binding,
                admission_generation,
            )
            && self.pid == binding.target_pid
            && self.binding
                == ProductionExecutionRunAdmissionBindingV1::DynamicLocalDirect {
                    binding,
                    admission_generation,
                }
            && self
                .pin
                .as_ref()
                .is_some_and(|pin| pin.matches_committing_exact(binding.target_pid))
    }

    /// All fallible work completed before this method. The retained pin owns
    /// the only permitted `COMMITTING -> COMMITTED` transition.
    pub(crate) fn publish_run_admission_infallible(
        mut self,
        _permit: crate::proc::initial_image::InitialImageRunAdmissionPublishPermitV1,
    ) {
        let pin = self
            .pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let table = PROC_TABLE.lock();
        if !self.active
            || !table.get_opt(self.pid).is_some_and(|entry| {
                entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
            })
        {
            core::mem::forget(pin);
            drop(table);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        pin.publish_committed_infallible();
        drop(table);
        self.active = false;
    }

    /// EndpointBound publishes resource admission without execution admission.
    /// Bootstrap/LocalDirect retain their separate committed suffix above.
    pub(crate) fn publish_endpoint_initial_queue_pending_infallible(
        mut self,
        permit: crate::proc::initial_image::InitialImageEndpointRunAdmissionPublishPermitV1,
    ) {
        let expected = permit.projection();
        let pin = self
            .pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop());
        let table = PROC_TABLE.lock();
        if !self.active
            || self.pid != expected.target_pid
            || !abi::proc::is_dynamic_pid_v1(self.pid)
            || self.binding != ProductionExecutionRunAdmissionBindingV1::Dynamic(expected)
            || !pin.matches_committing_exact(self.pid)
            || !table.get_opt(self.pid).is_some_and(|entry| {
                entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
            })
        {
            core::mem::forget(pin);
            drop(table);
            core::mem::forget(self);
            proc_group_exit_preclaimed_fail_stop();
        }
        pin.publish_endpoint_initial_queue_pending_infallible();
        drop(table);
        self.active = false;
    }
}

impl Drop for ProductionExecutionRunAdmissionSealV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut table = PROC_TABLE.lock();
        self.pin
            .take()
            .unwrap_or_else(|| proc_group_exit_preclaimed_fail_stop())
            .poison_closed_infallible();
        table
            .poison_committed_creation_after_publication_failure(self.pid)
            .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
        self.active = false;
    }
}

impl InitialImageProcCommitSuffixV1 {
    pub(crate) fn retains_pre_handoff_exact(&self, pid: u32) -> bool {
        self.active
            && self.pid == pid
            && PROC_TABLE.lock().get_opt(pid).is_some_and(|entry| {
                entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
            })
            && crate::sched::execution_retirement::creation_admission_matches_exact(
                pid,
                abi::proc::ENV_CREATION_PHASE_COMMITTING,
            )
    }

    pub(crate) fn prepare_dynamic_run_admission_seal<
        const MAILBOX: usize,
        const PID_SLOTS: usize,
    >(
        mut self,
        claim: &crate::sched::execution_lifecycle::ExecutionLifecycleCommitClaimV1<
            '_,
            MAILBOX,
            PID_SLOTS,
        >,
        _permit: crate::proc::initial_image::DynamicInitialImageRunAdmissionPreparePermitV1,
    ) -> Result<ProductionExecutionRunAdmissionSealV1, ProcError> {
        let projection = claim.projection();
        if !self.retains_pre_handoff_exact(projection.target_pid)
            || !PROC_TABLE
                .lock()
                .get_opt(projection.target_pid)
                .is_some_and(|entry| {
                    entry.cr3_phys == projection.target_root
                        && entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                })
        {
            return Err(ProcError::Busy);
        }
        let pin = crate::sched::execution_retirement::pin_execution_run_admission_committing_exact(
            projection.target_pid,
        )
        .map_err(|_| ProcError::Busy)?;
        self.active = false;
        Ok(ProductionExecutionRunAdmissionSealV1 {
            pid: projection.target_pid,
            binding: ProductionExecutionRunAdmissionBindingV1::Dynamic(projection),
            pin: Some(pin),
            active: true,
        })
    }

    pub(crate) fn prepare_boot_service_run_admission_seal(
        mut self,
        owner: &crate::proc::initial_image::BootstrapInitialImageCommittedOwnerV1,
    ) -> Result<ProductionExecutionRunAdmissionSealV1, ProcError> {
        let identity = owner.run_admission_identity_exact();
        if !self.retains_pre_handoff_exact(identity.pid)
            || !PROC_TABLE
                .lock()
                .get_opt(identity.pid)
                .is_some_and(|entry| {
                    entry.cr3_phys == identity.root
                        && entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                })
        {
            return Err(ProcError::Busy);
        }
        let pin = crate::sched::execution_retirement::pin_execution_run_admission_committing_exact(
            identity.pid,
        )
        .map_err(|_| ProcError::Busy)?;
        self.active = false;
        Ok(ProductionExecutionRunAdmissionSealV1 {
            pid: identity.pid,
            binding: ProductionExecutionRunAdmissionBindingV1::Bootstrap(identity),
            pin: Some(pin),
            active: true,
        })
    }

    pub(crate) fn prepare_local_direct_run_admission_seal(
        mut self,
        owner: &crate::proc::initial_image::DynamicLocalInitialImageCommittedOwnerV1,
        admission_generation: u64,
    ) -> Result<ProductionExecutionRunAdmissionSealV1, ProcError> {
        let binding = owner.binding_exact();
        if !crate::sched::execution_creation::dynamic_local_initial_image_binding_matches_admission_v1(
            binding,
            admission_generation,
        ) || !self.retains_pre_handoff_exact(binding.target_pid)
            || !PROC_TABLE
                .lock()
                .get_opt(binding.target_pid)
                .is_some_and(|entry| {
                    entry.cr3_phys == binding.target_root
                        && entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
                })
        {
            return Err(ProcError::Busy);
        }
        let pin = crate::sched::execution_retirement::pin_execution_run_admission_committing_exact(
            binding.target_pid,
        )
        .map_err(|_| ProcError::Busy)?;
        self.active = false;
        Ok(ProductionExecutionRunAdmissionSealV1 {
            pid: binding.target_pid,
            binding: ProductionExecutionRunAdmissionBindingV1::DynamicLocalDirect {
                binding,
                admission_generation,
            },
            pin: Some(pin),
            active: true,
        })
    }
}

impl Drop for InitialImageProcCommitSuffixV1 {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut table = PROC_TABLE.lock();
        poison_failed_committed_creation_publication(
            &mut table,
            self.pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTING,
        );
        self.active = false;
    }
}

/// Commit only the Proc half while retaining the closed execution-admission
/// suffix. Initial-image callers must use this path instead of the generic
/// `finalize_creation_commit`, which publishes both halves together.
pub(crate) fn begin_initial_image_proc_commit_suffix(
    pid: u32,
) -> Result<InitialImageProcCommitSuffixV1, ProcError> {
    let mut table = PROC_TABLE.lock();
    if !table
        .get_opt(pid)
        .is_some_and(|entry| entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTING)
        || !crate::sched::execution_retirement::creation_admission_matches_exact(
            pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTING,
        )
    {
        return Err(ProcError::Busy);
    }
    table.finalize_initial_image_proc_commit(pid)?;
    if !crate::sched::execution_retirement::creation_admission_matches_exact(
        pid,
        abi::proc::ENV_CREATION_PHASE_COMMITTING,
    ) {
        poison_failed_committed_creation_publication(
            &mut table,
            pid,
            abi::proc::ENV_CREATION_PHASE_COMMITTING,
        );
        return Err(ProcError::Busy);
    }
    Ok(InitialImageProcCommitSuffixV1 { pid, active: true })
}

pub fn poison_creation(pid: u32) {
    let mut table = PROC_TABLE.lock();
    let Some(previous_phase) = table.get_opt(pid).map(|entry| entry.creation_phase) else {
        return;
    };
    if previous_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED {
        return;
    }
    let transition = crate::sched::execution_retirement::transition_creation_phase(
        pid,
        previous_phase,
        abi::proc::ENV_CREATION_PHASE_POISONED,
    )
    .or_else(|error| {
        if previous_phase == abi::proc::ENV_CREATION_PHASE_POISONED {
            crate::sched::execution_retirement::close_committed_creation_phase(
                pid,
                abi::proc::ENV_CREATION_PHASE_COMMITTED,
                abi::proc::ENV_CREATION_PHASE_POISONED,
            )
        } else {
            Err(error)
        }
    })
    .unwrap_or_else(|_| proc_group_exit_preclaimed_fail_stop());
    if table.poison_creation(pid).is_err() {
        proc_group_exit_preclaimed_fail_stop();
    }
    transition.commit();
}

pub fn set_entry_stack(pid: u32, entry: u64, stack: u64) -> Result<(), ProcError> {
    PROC_TABLE.lock().set_entry_stack(pid, entry, stack)
}

fn reclaim_unpublished_user_page_tables_or_fail_stop(
    owner: crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) {
    if let Err(owner) = owner.reclaim_unpublished() {
        core::mem::forget(owner);
        proc_group_exit_preclaimed_fail_stop();
    }
}

fn mapping_lease_identity(
    entry: ProcEntry,
) -> Option<crate::memory::mapping_lease::AddressSpaceIdentity> {
    let identity = crate::memory::mapping_lease::AddressSpaceIdentity {
        root: entry.cr3_phys,
        arch_context: crate::memory::mapping_lease::AddressSpaceIdentity::aarch_context(
            entry.l2_low_phys,
            entry.l2_userhi_phys,
            entry.l2_userhi13_phys,
            entry.l2_private_phys,
        ),
    };
    (identity.is_complete() && identity.arch_context.iter().all(|word| *word != 0))
        .then_some(identity)
}

#[derive(Debug)]
pub enum ProcError {
    InvalidPid,
    ReservedPid,
    TableFull,
    Busy,
    Teardown(crate::memory::proc_mem::ProcMemTeardownError),
}

impl From<registration_core::RegistrationError> for ProcError {
    fn from(error: registration_core::RegistrationError) -> Self {
        match error {
            registration_core::RegistrationError::InvalidPid => Self::InvalidPid,
            registration_core::RegistrationError::TableFull => Self::TableFull,
            registration_core::RegistrationError::Busy => Self::Busy,
        }
    }
}
