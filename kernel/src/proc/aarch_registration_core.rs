//! The actual AArch ProcTable slot mutations shared with host regression tests.
//!
//! Callers retain the ProcTable writer and the architecture-specific group-exit,
//! address-identity, creation-admission and closed-execution guards. This module
//! neither mints those authorities nor proves the physical-memory adapters.
use super::pid_generation_core;
use super::unpublished_generation::{
    UnpublishedGenerationIdentityV1, published_execution_generation_admission_for_pid_root,
};
const RESERVED_PID_BOUND: usize = abi::proc::PID_RESERVED_SERVICE_BOUND_V1;
fn encode_pid(index: usize, generation: u16) -> u32 {
    ((generation as u32) << abi::proc::PID_INDEX_BITS_V1)
        | ((index as u32) & abi::proc::PID_SLOT_MASK_V1)
}
fn decode_pid(pid: u32) -> (usize, u16) {
    (
        abi::proc::pid_slot_v1(pid),
        abi::proc::pid_generation_v1(pid) as u16,
    )
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RegistrationError {
    InvalidPid,
    TableFull,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcEntry {
    pub cr3_phys: u64,
    pub entry: u64,
    pub stack: u64,
    pub l2_low_phys: u64,
    pub l2_userhi_phys: u64,
    pub l2_userhi13_phys: u64,
    pub l2_private_phys: abi::aarch64_private_memory::PrivateL2,
    pub creation_creator_pid: u32,
    pub creation_phase: u8,
    pub creation_reserved: u8,
    pub creation_abort_generation: u16,
    pub creation_abort_res_id: u32,
    pub creation_root: u64,
}

impl Default for ProcEntry {
    fn default() -> Self {
        Self {
            creation_phase: 0,
            ..Self::new()
        }
    }
}

impl ProcEntry {
    /// ProcTable observation only; the caller must retain and revalidate the
    /// exact address identity, image owner, and creator authority separately.
    pub(super) fn matches_initial_image_phase(
        self,
        root: u64,
        expected_phase: u8,
        require_loaded_entry: bool,
    ) -> bool {
        self.cr3_phys == root
            && self.creation_phase == expected_phase
            && (!require_loaded_entry || (self.entry != 0 && self.stack != 0))
    }

    pub const fn new() -> Self {
        Self {
            cr3_phys: 0,
            entry: 0,
            stack: 0,
            l2_low_phys: 0,
            l2_userhi_phys: 0,
            l2_userhi13_phys: 0,
            l2_private_phys: [0; abi::aarch64_private_memory::PRIVATE_SLOTS],
            creation_creator_pid: 0,
            creation_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
            creation_reserved: 0,
            creation_abort_generation: 0,
            creation_abort_res_id: 0,
            creation_root: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProcSlot {
    pub(super) entry: ProcEntry,
    /// Exact common-cohort identity for a pre-CAS hidden publication.
    ///
    /// `used=true` is not sufficient for visibility when this is present:
    /// every reader must also observe the same current common selector
    /// admission.
    pub(super) cohort_identity:
        Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1>,
    pub(super) generation: u16,
    /// Allocation-time reservation that is deliberately invisible to
    /// `slot()`/`get_opt()`. Runtime generation domains must be claimed before
    /// this reservation is published as `used`.
    pub(super) registration_reserved: bool,
    /// Exact-generation normal retirement reservation. Unlike a group-exit
    /// terminal guard this does not hold the ProcTable lock, but it prevents a
    /// competing group reservation or mutation from entering between memory
    /// preflight and the irreversible reclaim suffix.
    pub(super) retirement_reserved: bool,
    /// Exact generation whose retirement must follow this closed or live task.
    retirement_parent: Option<(u32, u32)>,
    /// A generation without dependents never scans the table at retirement.
    has_retirement_children: bool,
    /// Held across slot clearing until the releasing caller publishes its result.
    reuse_deferred: bool,
    pub(super) used: bool,
}

impl ProcSlot {
    pub(super) fn available_for_registration(&self) -> bool {
        !self.used && !self.registration_reserved && !self.reuse_deferred
    }

    pub(super) const fn vacant() -> Self {
        Self {
            entry: ProcEntry::new(),
            cohort_identity: None,
            generation: 0,
            registration_reserved: false,
            retirement_reserved: false,
            retirement_parent: None,
            has_retirement_children: false,
            reuse_deferred: false,
            used: false,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Both checks and the binding execute under the same ProcTable writer that
/// admits release. A closed reservation is a dependent before it can run.
pub(super) fn bind_retirement_parent(slots: &mut [ProcSlot], child: u32, parent: u32) -> bool {
    let (ci, cg) = decode_pid(child);
    let (pi, pg) = decode_pid(parent);
    if ci == pi || ci < RESERVED_PID_BOUND || pi < RESERVED_PID_BOUND {
        return false;
    }
    if !slots.get(ci).is_some_and(|slot| {
        !slot.used
            && slot.registration_reserved
            && slot.generation == cg
            && slot
                .retirement_parent
                .is_none_or(|(owner, _)| owner != child)
    }) || !slots.get(pi).is_some_and(|slot| {
        slot.used
            && slot.generation == pg
            && !slot.retirement_reserved
            && slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
    }) {
        return false;
    }
    slots[ci].retirement_parent = Some((child, parent));
    slots[pi].has_retirement_children = true;
    true
}

/// Return the full PID, including the generation of a reservation that has
/// not reached user execution. Vacated slots do not extend a parent's life.
pub(super) fn retirement_child(slots: &[ProcSlot], parent: u32) -> Option<u32> {
    retirement_child_excluding(slots, parent, &[])
}

pub(super) fn retirement_child_excluding(
    slots: &[ProcSlot],
    parent: u32,
    except: &[u32],
) -> Option<u32> {
    let (index, generation) = decode_pid(parent);
    let owner = slots.get(index)?;
    if !owner.used || owner.generation != generation || !owner.has_retirement_children {
        return None;
    }
    slots.iter().enumerate().find_map(|(i, s)| {
        let full = encode_pid(i, s.generation);
        // The Linux exit publisher retains reuse_deferred through descriptor
        // cleanup and completion commit even after the native slot is cleared.
        (s.retirement_parent == Some((full, parent))
            && !except.contains(&full)
            && (s.used || s.registration_reserved || s.reuse_deferred))
            .then_some(full)
    })
}

/// Reservation candidates in physical slot order. A bit is never proof of a
/// visible process: a reserved, unpublished or retired generation may have no
/// public identity. The same ProcTable writer owns the bits and the slots.
pub(super) struct ProcSnapshotSlots([u64; abi::proc::PID_SLOT_COUNT_V1.div_ceil(64)]);

impl ProcSnapshotSlots {
    pub(super) const fn new() -> Self {
        Self([0; abi::proc::PID_SLOT_COUNT_V1.div_ceil(64)])
    }

    pub(super) fn reserve(&mut self, index: usize) {
        self.0[index / 64] |= 1u64 << (index % 64);
    }

    pub(super) fn vacate(&mut self, index: usize) {
        self.0[index / 64] &= !(1u64 << (index % 64));
    }

    pub(super) fn for_each_visible(
        &self,
        slots: &[ProcSlot],
        mut visit: impl FnMut(u32, &ProcEntry, u16, usize),
    ) {
        for (word_index, &candidate_word) in self.0.iter().enumerate() {
            let mut word = candidate_word;
            while word != 0 {
                let index = word_index * 64 + word.trailing_zeros() as usize;
                word &= word - 1;
                let slot = &slots[index];
                if let Some(pid) = proc_slot_visible_pid_exact(index, slot) {
                    visit(pid, &slot.entry, slot.generation, index);
                }
            }
        }
    }
}

pub(super) fn proc_slot_visible_pid_exact(index: usize, slot: &ProcSlot) -> Option<u32> {
    if !slot.used || !abi::proc::env_creation_phase_is_valid_v1(slot.entry.creation_phase) {
        return None;
    }
    let pid = if index < RESERVED_PID_BOUND {
        if slot.generation != 0 {
            return None;
        }
        index as u32
    } else {
        if slot.generation == 0 {
            return None;
        }
        encode_pid(index, slot.generation)
    };
    let Some(identity) = slot.cohort_identity else {
        return Some(pid);
    };
    if identity.full_pid() != pid || identity.root() != slot.entry.cr3_phys {
        return None;
    }
    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
        pid,
        slot.entry.cr3_phys,
    )
    .filter(|admission| admission.identity() == identity)
    .map(|_| pid)
}

/// A lost publication owner keeps the slot unavailable. Only the holder for
/// this exact, still-retained generation can reopen registration.
#[must_use]
pub(super) struct DeferredSlotReuse(u32);

impl DeferredSlotReuse {
    pub(super) fn acquire(slots: &mut [ProcSlot], pid: u32) -> Option<Self> {
        let index = abi::proc::pid_slot_v1(pid);
        let slot = slots.get_mut(index)?;
        if slot.reuse_deferred || proc_slot_visible_pid_exact(index, slot) != Some(pid) {
            return None;
        }
        slot.reuse_deferred = true;
        Some(Self(pid))
    }

    pub(super) fn finish(self, slots: &mut [ProcSlot]) -> bool {
        let (index, generation) = decode_pid(self.0);
        let Some(slot) = slots.get_mut(index) else {
            return false;
        };
        if !slot.reuse_deferred || slot.generation != generation {
            return false;
        }
        slot.reuse_deferred = false;
        true
    }
}

pub(super) fn reserve_registration_slot(
    slots: &mut [ProcSlot],
    pid: u32,
    entry: ProcEntry,
    slot_available: impl Fn(usize) -> bool,
) -> Result<(), RegistrationError> {
    let (idx, generation) = decode_pid(pid);
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || idx >= slots.len()
        || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
    {
        return Err(RegistrationError::InvalidPid);
    }
    if (idx < RESERVED_PID_BOUND && generation != 0)
        || (idx >= RESERVED_PID_BOUND && generation == 0)
    {
        return Err(RegistrationError::InvalidPid);
    }
    let slot = &mut slots[idx];
    if !slot.available_for_registration() || !slot_available(idx) {
        return Err(RegistrationError::Busy);
    }
    if idx >= RESERVED_PID_BOUND
        && !pid_generation_core::direct_registration_generation_allowed(slot.generation, generation)
    {
        return Err(RegistrationError::Busy);
    }
    slot.entry = ProcEntry::new();
    slot.cohort_identity = None;
    slot.generation = generation;
    slot.retirement_parent = None;
    slot.has_retirement_children = false;
    slot.registration_reserved = true;
    Ok(())
}

pub(super) fn reserve_alloc_registration_slot(
    slots: &mut [ProcSlot],
    next_hint: &mut usize,
    slot_available: impl Fn(usize) -> bool,
) -> Result<u32, RegistrationError> {
    let cap = slots.len();
    if cap <= RESERVED_PID_BOUND {
        return Err(RegistrationError::TableFull);
    }
    let mut idx = (*next_hint).max(RESERVED_PID_BOUND);
    for _ in 0..cap {
        if idx >= cap {
            idx = RESERVED_PID_BOUND;
        }
        let slot = &mut slots[idx];
        if slot.available_for_registration() && slot_available(idx) {
            let Some(next_generation) = pid_generation_core::next_pid_generation(slot.generation)
            else {
                idx = idx.saturating_add(1);
                continue;
            };
            slot.entry = ProcEntry::new();
            slot.cohort_identity = None;
            slot.generation = next_generation;
            slot.retirement_parent = None;
            slot.has_retirement_children = false;
            slot.registration_reserved = true;
            *next_hint = idx + 1;
            return Ok(encode_pid(idx, next_generation));
        }
        idx = idx.saturating_add(1);
    }
    Err(RegistrationError::TableFull)
}

pub(super) fn publish_reserved_registration(
    slots: &mut [ProcSlot],
    pid: u32,
    entry: ProcEntry,
) -> bool {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
    {
        return false;
    }
    let (idx, generation) = decode_pid(pid);
    let Some(slot) = slots.get_mut(idx) else {
        return false;
    };
    if slot.used
        || !slot.registration_reserved
        || (idx >= RESERVED_PID_BOUND && slot.generation != generation)
        || (idx < RESERVED_PID_BOUND && generation != 0)
    {
        return false;
    }
    slot.entry = entry;
    slot.cohort_identity = None;
    slot.registration_reserved = false;
    slot.used = true;
    true
}

pub(super) fn abort_reserved_registration(
    slots: &mut [ProcSlot],
    next_hint: &mut usize,
    pid: u32,
) -> bool {
    if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
        return false;
    }
    let (idx, generation) = decode_pid(pid);
    let Some(slot) = slots.get_mut(idx) else {
        return false;
    };
    if slot.used
        || !slot.registration_reserved
        || (idx >= RESERVED_PID_BOUND && slot.generation != generation)
        || (idx < RESERVED_PID_BOUND && generation != 0)
    {
        return false;
    }
    slot.entry = ProcEntry::new();
    slot.cohort_identity = None;
    slot.registration_reserved = false;
    if idx < *next_hint {
        *next_hint = idx.max(RESERVED_PID_BOUND);
    }
    true
}

pub(super) fn pair_identities_are_exact(identities: [UnpublishedGenerationIdentityV1; 2]) -> bool {
    let [first, second] = identities;
    identities.iter().all(|identity| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            identity.cap_table_owner_generation(),
        ) == Some(*identity)
    }) && first.full_pid() != second.full_pid()
        && first.root() != second.root()
        && abi::proc::pid_slot_v1(first.full_pid()) != abi::proc::pid_slot_v1(second.full_pid())
}

pub(super) fn hidden_pair_can_stage_exact(
    slots: &[ProcSlot],
    identities: [UnpublishedGenerationIdentityV1; 2],
    entries: [ProcEntry; 2],
) -> bool {
    pair_identities_are_exact(identities)
        && identities
            .iter()
            .copied()
            .zip(entries)
            .all(|(identity, entry)| {
                let (index, generation) = decode_pid(identity.full_pid());
                slots.get(index).is_some_and(|slot| {
                    !slot.used
                        && slot.registration_reserved
                        && !slot.retirement_reserved
                        && slot.cohort_identity.is_none()
                        && slot.generation == generation
                        && entry.cr3_phys == identity.root()
                        && entry.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
                })
            })
}

/// Validate the whole pair before writing either slot. The adapter additionally
/// requires its closed execution gate witness under the same retained writer.
pub(super) fn stage_hidden_pair_exact(
    slots: &mut [ProcSlot],
    identities: [UnpublishedGenerationIdentityV1; 2],
    mut entries: [ProcEntry; 2],
) -> bool {
    if !hidden_pair_can_stage_exact(slots, identities, entries) {
        return false;
    }
    for entry in &mut entries {
        entry.creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
    }
    for (identity, entry) in identities.into_iter().zip(entries) {
        let slot = &mut slots[abi::proc::pid_slot_v1(identity.full_pid())];
        slot.entry = entry;
        slot.cohort_identity = Some(identity);
        slot.registration_reserved = false;
        slot.used = true;
    }
    true
}

pub(super) fn hidden_pair_exact(
    slots: &[ProcSlot],
    identities: [UnpublishedGenerationIdentityV1; 2],
) -> bool {
    pair_identities_are_exact(identities)
        && identities.into_iter().all(|identity| {
            let (index, generation) = decode_pid(identity.full_pid());
            slots.get(index).is_some_and(|slot| {
                slot.used
                    && !slot.registration_reserved
                    && !slot.retirement_reserved
                    && slot.generation == generation
                    && slot.cohort_identity == Some(identity)
                    && slot.entry.cr3_phys == identity.root()
                    && slot.entry.creation_phase == abi::proc::ENV_CREATION_PHASE_COMMITTED
            }) && published_execution_generation_admission_for_pid_root(
                identity.full_pid(),
                identity.root(),
            )
            .is_none()
        })
}

/// Roll back only a complete, still-hidden pair. A published selector, stale
/// participant, or wrong root prevents every write, including the first slot.
pub(super) fn rollback_hidden_pair_exact(
    slots: &mut [ProcSlot],
    identities: [UnpublishedGenerationIdentityV1; 2],
) -> bool {
    if !hidden_pair_exact(slots, identities) {
        return false;
    }
    for identity in identities.into_iter().rev() {
        let slot = &mut slots[abi::proc::pid_slot_v1(identity.full_pid())];
        slot.entry = ProcEntry::new();
        slot.cohort_identity = None;
        slot.registration_reserved = true;
        slot.used = false;
    }
    true
}

/// Loading fills only the entry and stack of the already-owned root. All
/// table and creation metadata must remain the reservation's exact values.
pub(super) fn initial_entry_completion_is_exact(reserved: ProcEntry, loaded: ProcEntry) -> bool {
    let mut expected = reserved;
    expected.entry = loaded.entry;
    expected.stack = loaded.stack;
    reserved.cr3_phys != 0
        && reserved.creation_phase == abi::proc::ENV_CREATION_PHASE_CREATING
        && expected == loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::mapping_lease::{
        AddressSpaceIdentity, MappingLeaseRegistry, RootMemberRegistrationV1,
    };

    #[test]
    fn snapshot_candidates_preserve_sparse_slot_order_and_exact_visibility() {
        let mut slots = alloc::vec![ProcSlot::vacant(); abi::proc::PID_SLOT_COUNT_V1];
        let mut index = ProcSnapshotSlots::new();
        let reserved = 2;
        let first = encode_pid(64, 1);
        let last = encode_pid(slots.len() - 1, 1);
        let read = |index: &ProcSnapshotSlots, slots: &[ProcSlot]| {
            let mut visible = alloc::vec::Vec::new();
            index.for_each_visible(slots, |pid, _, _, _| visible.push(pid));
            visible
        };
        for pid in [last, first, reserved] {
            reserve_registration_slot(&mut slots, pid, ProcEntry::new(), |_| true).unwrap();
            index.reserve(abi::proc::pid_slot_v1(pid));
        }
        assert!(read(&index, &slots).is_empty());
        for pid in [last, first, reserved] {
            assert!(publish_reserved_registration(
                &mut slots,
                pid,
                ProcEntry::new()
            ));
        }
        assert_eq!(read(&index, &slots), [reserved, first, last]);
        slots[64].used = false;
        assert_eq!(read(&index, &slots), [reserved, last]);
        index.vacate(64);
        let reused = encode_pid(64, 2);
        reserve_registration_slot(&mut slots, reused, ProcEntry::new(), |_| true).unwrap();
        index.reserve(64);
        assert!(publish_reserved_registration(
            &mut slots,
            reused,
            ProcEntry::new()
        ));
        assert_eq!(read(&index, &slots), [reserved, reused, last]);
    }

    #[test]
    fn retirement_parent_covers_hidden_birth_until_its_exact_generation_retires() {
        let mut slots = [ProcSlot::vacant(); RESERVED_PID_BOUND + 4];
        let mut hint = RESERVED_PID_BOUND;
        let parent = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert!(publish_reserved_registration(
            &mut slots,
            parent,
            ProcEntry::new()
        ));
        let child = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert!(bind_retirement_parent(&mut slots, child, parent));
        assert_eq!(retirement_child(&slots, parent), Some(child));
        assert!(!bind_retirement_parent(&mut slots, child, parent));
        let ci = decode_pid(child).0;
        slots[ci].registration_reserved = false;
        slots[ci].reuse_deferred = true;
        assert_eq!(retirement_child(&slots, parent), Some(child));
        slots[ci].reuse_deferred = false;
        slots[ci].registration_reserved = true;
        assert!(abort_reserved_registration(&mut slots, &mut hint, child));
        assert_eq!(retirement_child(&slots, parent), None);
        let reused = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert_ne!(reused, child);
        assert!(publish_reserved_registration(
            &mut slots,
            reused,
            ProcEntry::new()
        ));
        assert_eq!(retirement_child(&slots, parent), None);
        let next = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        slots[decode_pid(parent).0].retirement_reserved = true;
        assert!(!bind_retirement_parent(&mut slots, next, parent));
    }

    fn entry(root: u64) -> ProcEntry {
        ProcEntry {
            cr3_phys: root,
            creation_root: root,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            ..ProcEntry::new()
        }
    }

    fn root_member_identity(root: u64) -> AddressSpaceIdentity {
        AddressSpaceIdentity {
            root,
            arch_context: AddressSpaceIdentity::aarch_context(
                root + 4096,
                root + 8192,
                root + 12288,
                core::array::from_fn(|index| root + (index as u64 + 4) * 4096),
            ),
        }
    }

    #[test]
    fn retiring_slot_waits_for_publication_even_without_a_scheduler_fence() {
        let mut slots = [ProcSlot::vacant(); RESERVED_PID_BOUND + 2];
        let index = RESERVED_PID_BOUND;
        let mut hint = index;
        let old = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        let next = encode_pid(index, 2);
        assert!(publish_reserved_registration(
            &mut slots,
            old,
            entry(0x40_0000)
        ));
        assert!(DeferredSlotReuse::acquire(&mut slots, next).is_none());
        let hold = DeferredSlotReuse::acquire(&mut slots, old).unwrap();
        assert!(DeferredSlotReuse::acquire(&mut slots, old).is_none());
        // The release has cleared ProcTable, while its completion is pending.
        slots[index].used = false;
        slots[index].entry = ProcEntry::new();
        assert_eq!(proc_slot_visible_pid_exact(index, &slots[index]), None);
        assert!(!DeferredSlotReuse(next).finish(&mut slots));
        assert_eq!(
            reserve_registration_slot(&mut slots, next, entry(0x40_0000), |_| true),
            Err(RegistrationError::Busy)
        );
        hint = index;
        let other = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert_ne!(decode_pid(other).0, index);
        assert_eq!(
            reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true),
            Err(RegistrationError::TableFull)
        );
        assert!(hold.finish(&mut slots));
        assert_eq!(
            reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true),
            Ok(next)
        );
        assert!(publish_reserved_registration(
            &mut slots,
            next,
            entry(0x40_0000)
        ));
        // A known pre-release failure cancels while the exact member is live.
        let cancelled = DeferredSlotReuse::acquire(&mut slots, next).unwrap();
        assert!(cancelled.finish(&mut slots));
        assert_eq!(
            proc_slot_visible_pid_exact(index, &slots[index]),
            Some(next)
        );
    }

    #[test]
    fn root_member_pending_slot_ready_and_proc_publication_have_no_gap() {
        let root = 0x40_0000;
        let mut registry = MappingLeaseRegistry::new();
        let mut slots = [ProcSlot::vacant(); 8];
        let mut hint = RESERVED_PID_BOUND;
        let parent = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert!(publish_reserved_registration(
            &mut slots,
            parent,
            entry(root)
        ));
        let incarnation = registry
            .attach_pid(parent, root_member_identity(root))
            .unwrap();
        let child = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        let mut member = RootMemberRegistrationV1::new(
            registry
                .prepare_root_member_introduction(child, root)
                .unwrap(),
        );
        assert!(member.has_custody() && !member.publication_ready(child, root));
        assert!(member.pending_for(child, root, incarnation));
        assert!(!member.pending_for(child, root, incarnation + 1));
        assert!(
            !RootMemberRegistrationV1::new(
                registry
                    .prepare_root_member_introduction(child, root + 0x1000)
                    .unwrap()
            )
            .has_custody()
        );
        assert_eq!(slots[abi::proc::pid_slot_v1(child)].entry.cr3_phys, 0);
        assert!(
            registry
                .prepare_single_root_member_exclusion(parent, root, incarnation)
                .is_err()
        );
        assert!(
            registry
                .prepare_root_member_retirement(parent, root)
                .is_err()
        );
        member
            .prepare_publication_with(|ticket| {
                registry.prepare_root_member_publication(ticket, child, root)
            })
            .unwrap();
        assert!(member.publication_ready(child, root));
        let attach = registry
            .prepare_attach_pid_identity(child, root_member_identity(root))
            .unwrap();
        assert!(
            registry
                .prepare_single_root_member_exclusion(parent, root, incarnation)
                .is_err()
        );
        let attached = registry.commit_prepared_attach_identity_infallible(attach);
        assert!(attached.joined());
        assert!(slot_is_reserved_invisible(&slots, child));
        assert!(
            registry
                .prepare_root_member_retirement(parent, root)
                .is_err()
        );
        assert!(publish_reserved_registration(
            &mut slots,
            child,
            entry(root)
        ));
        member.commit_after_proc_visible_infallible();
        assert!(!member.has_custody());
        // Drop only this fixture's MappingLease child member; physical Proc
        // teardown is not part of this host registration test.
        registry
            .detach_pid(
                child,
                abi::mapping_lease::MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
            )
            .unwrap();
        let retiring = registry
            .prepare_root_member_retirement(parent, root)
            .unwrap();
        assert!(
            registry
                .prepare_root_member_introduction(0x3007, root)
                .is_err()
        );
        drop(retiring);
    }

    fn slot_is_reserved_invisible(slots: &[ProcSlot], pid: u32) -> bool {
        let slot = &slots[abi::proc::pid_slot_v1(pid)];
        slot.registration_reserved && !slot.used
    }

    #[test]
    fn root_member_abort_keeps_ticket_through_slot_rollback_and_rejects_reused_pid() {
        let root = 0x40_0000;
        let parent = 2;
        let mut registry = MappingLeaseRegistry::new();
        let incarnation = registry
            .attach_pid(parent, root_member_identity(root))
            .unwrap();
        let mut slots = [ProcSlot::vacant(); 7];
        let mut hint = RESERVED_PID_BOUND;
        let old = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        let mut member = RootMemberRegistrationV1::new(
            registry
                .prepare_root_member_introduction(old, root)
                .unwrap(),
        );
        assert!(
            member
                .prepare_publication_with(|ticket| registry.prepare_root_member_publication(
                    ticket,
                    old,
                    root + 0x1000
                ))
                .is_err()
        );
        assert!(slot_is_reserved_invisible(&slots, old));
        assert!(abort_reserved_registration(&mut slots, &mut hint, old));
        assert!(
            registry
                .prepare_root_member_retirement(parent, root)
                .is_err()
        );
        let reused = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert_ne!(old, reused);
        assert!(
            member
                .prepare_publication_with(
                    |ticket| registry.prepare_root_member_publication(ticket, reused, root)
                )
                .is_err()
        );
        assert!(!publish_reserved_registration(&mut slots, old, entry(root)));
        assert!(abort_reserved_registration(&mut slots, &mut hint, reused));
        drop(member);
        let exclusion = registry
            .prepare_single_root_member_exclusion(parent, root, incarnation)
            .unwrap();
        assert!(exclusion.matches(root, incarnation));
    }

    #[test]
    fn initial_image_abort_observation_accepts_empty_and_partial_entry() {
        for (loaded_entry, stack) in [(0, 0), (0x10_0000, 0), (0, 0x20_0000)] {
            let image = ProcEntry {
                entry: loaded_entry,
                stack,
                ..entry(0x40_0000)
            };
            assert!(image.matches_initial_image_phase(
                0x40_0000,
                abi::proc::ENV_CREATION_PHASE_CREATING,
                false,
            ));
            assert!(!image.matches_initial_image_phase(
                0x40_0000,
                abi::proc::ENV_CREATION_PHASE_CREATING,
                true,
            ));
        }
    }

    #[test]
    fn initial_image_observation_preserves_root_phase_and_loaded_entry_checks() {
        for loaded_entry in [0, 0x10_0000] {
            for stack in [0, 0x20_0000] {
                for phase in 0..=u8::MAX {
                    let image = ProcEntry {
                        entry: loaded_entry,
                        stack,
                        creation_phase: phase,
                        ..entry(0x40_0000)
                    };
                    for require_loaded_entry in [false, true] {
                        assert!(!image.matches_initial_image_phase(
                            0x50_0000,
                            abi::proc::ENV_CREATION_PHASE_CREATING,
                            require_loaded_entry,
                        ));
                        let expected = phase == abi::proc::ENV_CREATION_PHASE_CREATING
                            && (!require_loaded_entry || (loaded_entry != 0 && stack != 0));
                        assert_eq!(
                            image.matches_initial_image_phase(
                                0x40_0000,
                                abi::proc::ENV_CREATION_PHASE_CREATING,
                                require_loaded_entry,
                            ),
                            expected,
                            "phase={phase} entry={loaded_entry} stack={stack} require_loaded={require_loaded_entry}",
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn allocated_registration_is_invisible_and_cannot_be_reserved_twice() {
        let mut slots = [ProcSlot::vacant(); 8];
        let reserved = slots[..RESERVED_PID_BOUND].to_vec();
        let mut hint = 0;
        let pid = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        let index = abi::proc::pid_slot_v1(pid);
        assert_eq!(index, RESERVED_PID_BOUND);
        assert_eq!(abi::proc::pid_generation_v1(pid), 1);
        assert_eq!(hint, index + 1);
        assert!(slots[index].registration_reserved);
        assert_eq!(proc_slot_visible_pid_exact(index, &slots[index]), None);
        let held = slots;
        assert_eq!(
            reserve_registration_slot(&mut slots, pid, entry(0x20_0000), |_| true),
            Err(RegistrationError::Busy)
        );
        assert_eq!(slots, held);
        assert_eq!(&slots[..RESERVED_PID_BOUND], reserved.as_slice());
        assert!(abort_reserved_registration(&mut slots, &mut hint, pid));
        assert_eq!(hint, index);
        assert_eq!(slots[index].generation, 1);
        assert_eq!(
            reserve_registration_slot(&mut slots, pid, entry(0x20_0000), |_| true),
            Err(RegistrationError::Busy)
        );
        let next = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert_eq!(abi::proc::pid_slot_v1(next), index);
        assert_eq!(abi::proc::pid_generation_v1(next), 2);
        let new_owner = slots;
        let reserved_hint = hint;
        assert!(!abort_reserved_registration(&mut slots, &mut hint, pid));
        assert!(!publish_reserved_registration(
            &mut slots,
            pid,
            entry(0x20_0000)
        ));
        assert_eq!(slots, new_owner);
        assert_eq!(hint, reserved_hint);
        assert!(publish_reserved_registration(
            &mut slots,
            next,
            entry(0x40_0000)
        ));
        assert_eq!(
            proc_slot_visible_pid_exact(index, &slots[index]),
            Some(next)
        );
        assert!(!abort_reserved_registration(&mut slots, &mut hint, next));
    }

    #[test]
    fn older_retirement_holds_a_vacant_slot_until_terminal_publication() {
        use crate::sched::execution_retirement_core::{ExactPidSetV1, ExecutionSetRetirementV1};
        let mut slots = [ProcSlot::vacant(); 8];
        let mut hint = RESERVED_PID_BOUND;
        let retirement = ExecutionSetRetirementV1::<8>::new();
        let available = |slot| retirement.slot_available_for_registration(slot);
        let old = reserve_alloc_registration_slot(&mut slots, &mut hint, available).unwrap();
        let index = abi::proc::pid_slot_v1(old);
        let members = ExactPidSetV1::<1>::from_sorted(&[old]).unwrap();
        let mut fence = retirement.reserve(members).unwrap();
        // Model the irreversible table removal while the exit owner still
        // owes its final notifications and status publication.
        assert!(abort_reserved_registration(&mut slots, &mut hint, old));
        let next = encode_pid(index, slots[index].generation + 1);
        assert_eq!(
            reserve_registration_slot(&mut slots, next, entry(0x20_0000), available),
            Err(RegistrationError::Busy)
        );
        let peer = reserve_alloc_registration_slot(&mut slots, &mut hint, available).unwrap();
        assert_ne!(abi::proc::pid_slot_v1(peer), index);
        assert_eq!(
            slots[index].generation,
            abi::proc::pid_generation_v1(old) as u16
        );
        fence.abort(fence.epoch()).unwrap();
        hint = index;
        assert_eq!(
            reserve_alloc_registration_slot(&mut slots, &mut hint, available),
            Ok(next)
        );
    }

    #[test]
    fn allocator_scans_reserved_used_and_exhausted_slots_without_wrap() {
        let mut slots = [ProcSlot::vacant(); RESERVED_PID_BOUND + 4];
        let mut hint = 0;
        let reserved = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        let used = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert!(publish_reserved_registration(
            &mut slots,
            used,
            entry(0x20_0000)
        ));
        // Seed a terminal historical generation; this is a negative input, not an allocator result.
        slots[RESERVED_PID_BOUND + 2].generation = u16::MAX;
        hint = usize::MAX;
        let before = slots;
        let allocated = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
        assert_eq!(abi::proc::pid_slot_v1(allocated), RESERVED_PID_BOUND + 3);
        assert_eq!(
            &slots[..RESERVED_PID_BOUND + 3],
            &before[..RESERVED_PID_BOUND + 3]
        );
        assert_eq!(
            reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true),
            Err(RegistrationError::TableFull)
        );
        assert!(abort_reserved_registration(&mut slots, &mut hint, reserved));
        assert_eq!(slots[RESERVED_PID_BOUND + 2].generation, u16::MAX);
    }

    #[test]
    fn loaded_entry_preserves_every_reserved_root_and_creation_field() {
        let reserved = ProcEntry {
            l2_low_phys: 0x30_0000,
            l2_userhi_phys: 0x40_0000,
            l2_userhi13_phys: 0x50_0000,
            l2_private_phys: core::array::from_fn(|index| 0x60_0000 + index as u64 * 4096),
            ..entry(0x20_0000)
        };
        let loaded = ProcEntry {
            entry: 0x8000,
            stack: 0x10000,
            ..reserved
        };
        assert!(initial_entry_completion_is_exact(reserved, loaded));
        let mut variants = [loaded; 10 + abi::aarch64_private_memory::PRIVATE_SLOTS];
        variants[0].cr3_phys += 0x1000;
        variants[1].l2_low_phys += 0x1000;
        variants[2].l2_userhi_phys += 0x1000;
        variants[3].l2_userhi13_phys += 0x1000;
        for (index, record) in variants[10..].iter_mut().enumerate() {
            record.l2_private_phys[index] += 0x1000;
        }
        variants[4].creation_creator_pid = 1;
        variants[5].creation_phase = abi::proc::ENV_CREATION_PHASE_COMMITTED;
        variants[6].creation_reserved = 1;
        variants[7].creation_abort_generation = 1;
        variants[8].creation_abort_res_id = 1;
        variants[9].creation_root += 0x1000;
        for changed in variants {
            assert!(!initial_entry_completion_is_exact(reserved, changed));
        }
        assert!(!initial_entry_completion_is_exact(ProcEntry::new(), loaded));
    }
}
