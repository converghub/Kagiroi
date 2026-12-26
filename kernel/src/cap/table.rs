#[path = "event_observation.rs"]
mod event_observation;
#[path = "event_projection.rs"]
#[cfg(any(test, target_arch = "aarch64"))]
mod event_projection;
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) use event_projection::EventTxProjectionCapControlV1;
#[cfg(any(test, target_arch = "aarch64"))]
#[path = "iommu_control.rs"]
mod iommu_control;
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) use iommu_control::{IommuBindingDelegationCapControlV2, IommuCapControlV2};

use crate::cap::Capability;
use crate::cap::active_resource_observation_core::{
    self, CAP_TABLE_ACTIVE, ResourceObservationV1, ResourceTokenV1,
};
use crate::cap::resid::ResId;
use crate::proc::{MAX_ENVS, pid_index};
use crate::sync::{Mutex, MutexGuard};
use abi::capability::CapabilityDomain;
use abi::namespace::NamespaceId;
use alloc::vec::Vec;
use core::marker::PhantomData;
use sha2::{Digest, Sha256};

/// Fixed control geometry: endpoint budget plus its unchanged headroom.
pub const MAX_CAPS_PER_PROC: usize = 128;
#[path = "slot_storage.rs"]
mod slot_storage;
#[cfg(any(test, target_arch = "aarch64"))]
use slot_storage::CapRamBatchPreparationV1;
use slot_storage::{CapSlotPreparationV1, CapSlotStorageV1};
pub const MAX_RESIDENT_CAPS_PER_PROC_V1: usize =
    MAX_CAPS_PER_PROC + slot_storage::MAX_RAM_CAPS_PER_PROC_V1;
// Exact resident slot ordinals are encoded as u16 in authority projections.
const _: () = assert!(MAX_RESIDENT_CAPS_PER_PROC_V1 <= u16::MAX as usize);

const _: [(); MAX_CAPS_PER_PROC] = [();
    abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
        + abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_NON_ENDPOINT_CAP_SLOT_HEADROOM_V1];

const CAP_TABLE_FREE: u8 = 0;
const CAP_TABLE_RESERVED: u8 = 1;
const CAP_TABLE_SEALED: u8 = 3;
const CAP_TABLE_PAIR_TERMINAL_RETAINED_V1: u8 = 4;
const CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1: u8 = u8::MAX;
const CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1: usize = 2;
const CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1: [usize; 2] = [0, 1];
const CAP_TABLE_COHORT_PAIR_REVERSE_ORDINALS_V1: [usize; 2] = [1, 0];
const PROTECTED_ENDPOINT_TARGET_PROJECTION_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.target_projection.v1\0";
const PROTECTED_ENDPOINT_LOCAL_RESIDENCY_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected_endpoint.local_residency.v1\0";

#[derive(Copy, Clone, PartialEq, Eq)]
struct CapSlot {
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    /// Non-cycling identity of this exact publication. Capability tokens can
    /// legitimately be byte-identical across repeated D grants, so rollback
    /// must bind the publication rather than only the token.
    publication_epoch: u64,
    valid: bool,
}

impl CapSlot {
    const fn vacant() -> Self {
        Self {
            cap: Capability::empty(),
            namespace: NamespaceId::root(),
            domain: CapabilityDomain::GENERIC,
            publication_epoch: 0,
            valid: false,
        }
    }
}

#[derive(Copy, Clone)]
pub struct CapSnapshot {
    pub cap: Capability,
    pub namespace: NamespaceId,
    pub domain: CapabilityDomain,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CapTableError;

impl Default for CapSnapshot {
    fn default() -> Self {
        Self {
            cap: Capability::empty(),
            namespace: NamespaceId::root(),
            domain: CapabilityDomain::GENERIC,
        }
    }
}

#[cfg_attr(test, derive(Clone))]
struct CapTable {
    slots: CapSlotStorageV1,
    owner_pid: u32,
    phase: u8,
    protected_endpoint_slot_count: u8,
    cohort_root: u64,
    cohort_root_generation: u64,
    cohort_pair_peer_pid: u32,
    cohort_pair_ordinal: u8,
}

impl CapTable {
    const fn new() -> Self {
        Self {
            slots: CapSlotStorageV1::new(),
            owner_pid: 0,
            phase: CAP_TABLE_FREE,
            protected_endpoint_slot_count: 0,
            cohort_root: 0,
            cohort_root_generation: 0,
            cohort_pair_peer_pid: 0,
            cohort_pair_ordinal: CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1,
        }
    }

    fn publish_prepared(
        &mut self,
        preparation: CapSlotPreparationV1,
        cap: Capability,
        namespace: NamespaceId,
        domain: CapabilityDomain,
        publication_epoch: u64,
    ) -> usize {
        if publication_epoch == 0 {
            cap_table_publication_fail_stop();
        }
        let index = preparation.index;
        drop(preparation.install(&mut self.slots));
        self.slots[index] = CapSlot {
            cap,
            namespace,
            domain,
            publication_epoch,
            valid: true,
        };
        index
    }

    fn contains(&self, res_id: u32) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.valid && slot.cap.res_id == res_id)
    }

    fn get(&self, res_id: u32) -> Option<CapSlot> {
        self.slots
            .iter()
            .find(|slot| slot.valid && slot.cap.res_id == res_id)
            .copied()
    }

    fn resource_slot_index(&self, res_id: u32) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.valid && slot.cap.res_id == res_id)
    }

    fn clear(&mut self) {
        for slot in self.slots.iter_mut() {
            *slot = CapSlot::vacant();
        }
        self.slots.release_ram_capacity();
        self.protected_endpoint_slot_count = 0;
        self.cohort_root = 0;
        self.cohort_root_generation = 0;
        self.cohort_pair_peer_pid = 0;
        self.cohort_pair_ordinal = CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1;
    }

    fn clear_publications_for_terminal_commit(&mut self) {
        for slot in self.slots.iter_mut() {
            *slot = CapSlot::vacant();
        }
        self.slots.release_ram_capacity();
        self.protected_endpoint_slot_count = 0;
        if cap_table_is_scalar_cohort_member_v1(self) {
            self.cohort_root = 0;
            self.cohort_root_generation = 0;
            self.owner_pid = 0;
            self.phase = CAP_TABLE_FREE;
        } else {
            self.phase = CAP_TABLE_PAIR_TERMINAL_RETAINED_V1;
        }
    }

    fn snapshot(&self, out: &mut [CapSnapshot]) -> usize {
        let mut copied = 0usize;
        let mut total = 0usize;
        for slot in self.slots.iter() {
            if !slot.valid {
                continue;
            }
            if generic_cap_table_observation_denied_v1(ResId::new(slot.cap.res_id)) {
                continue;
            }
            if copied < out.len() {
                out[copied] = CapSnapshot {
                    cap: slot.cap,
                    namespace: slot.namespace,
                    domain: slot.domain,
                };
                copied += 1;
            }
            total += 1;
        }
        total
    }

    #[cfg(test)]
    fn remove(&mut self, res_id: u32) -> bool {
        for slot in self.slots.iter_mut() {
            if slot.valid && slot.cap.res_id == res_id {
                *slot = CapSlot::vacant();
                return true;
            }
        }
        false
    }
}

pub struct CapTableSet {
    tables: [CapTable; MAX_ENVS],
    next_publication_epoch: u64,
}

impl CapTableSet {
    const fn new() -> Self {
        Self {
            tables: [const { CapTable::new() }; MAX_ENVS],
            next_publication_epoch: 1,
        }
    }

    fn allocate_publication_epoch(&mut self) -> Result<u64, CapTableError> {
        let epoch = self.next_publication_epoch;
        let next = epoch.checked_add(1).ok_or(CapTableError)?;
        if epoch == 0 {
            return Err(CapTableError);
        }
        self.next_publication_epoch = next;
        Ok(epoch)
    }

    fn table_mut(&mut self, pid: u32) -> Option<&mut CapTable> {
        let idx = pid_index(pid);
        let table = self.tables.get_mut(idx)?;
        (pid != 0 && table.owner_pid == pid && table.phase == CAP_TABLE_ACTIVE).then_some(table)
    }

    fn table(&self, pid: u32) -> Option<&CapTable> {
        let idx = pid_index(pid);
        let table = self.tables.get(idx)?;
        (pid != 0 && table.owner_pid == pid && table.phase == CAP_TABLE_ACTIVE).then_some(table)
    }

    fn claim_generation(&mut self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let Some(table) = self.tables.get_mut(pid_index(pid)) else {
            return false;
        };
        if table.owner_pid != 0
            || table.phase != CAP_TABLE_FREE
            || table.slots.iter().any(|slot| slot.valid)
            || table.cohort_root != 0
            || table.cohort_root_generation != 0
            || table.cohort_pair_peer_pid != 0
            || table.cohort_pair_ordinal != CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
        {
            return false;
        }
        table.owner_pid = pid;
        table.phase = CAP_TABLE_RESERVED;
        true
    }

    #[cfg(any(target_arch = "aarch64", test))]
    fn publish_generation(&mut self, pid: u32) -> bool {
        let Some(table) = self.tables.get_mut(pid_index(pid)) else {
            return false;
        };
        if pid == 0
            || table.owner_pid != pid
            || table.phase != CAP_TABLE_RESERVED
            || table.cohort_root != 0
            || table.cohort_root_generation != 0
            || table.cohort_pair_peer_pid != 0
            || table.cohort_pair_ordinal != CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
        {
            return false;
        }
        table.phase = CAP_TABLE_ACTIVE;
        true
    }

    #[cfg_attr(
        target_arch = "x86_64",
        allow(
            dead_code,
            reason = "x86 claims CapTable last and therefore has no post-claim rollback edge"
        )
    )]
    fn rollback_generation_claim(&mut self, pid: u32) -> bool {
        let Some(table) = self.tables.get_mut(pid_index(pid)) else {
            return false;
        };
        if pid == 0
            || table.owner_pid != pid
            || table.phase != CAP_TABLE_RESERVED
            || table.cohort_root != 0
            || table.cohort_root_generation != 0
            || table.cohort_pair_peer_pid != 0
            || table.cohort_pair_ordinal != CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
        {
            return false;
        }
        table.clear();
        table.owner_pid = 0;
        table.phase = CAP_TABLE_FREE;
        true
    }

    fn insert(
        &mut self,
        pid: u32,
        cap: Capability,
        namespace: NamespaceId,
        domain: CapabilityDomain,
    ) -> Result<(), CapTableError> {
        let table = self.table(pid).ok_or(CapTableError)?;
        let preparation = table.slots.prepare(cap.res_id, false)?;
        let publication_epoch = self.allocate_publication_epoch()?;
        self.table_mut(pid).ok_or(CapTableError)?.publish_prepared(
            preparation,
            cap,
            namespace,
            domain,
            publication_epoch,
        );
        Ok(())
    }

    fn contains(&self, pid: u32, res_id: u32) -> bool {
        self.table(pid)
            .map(|table| table.contains(res_id))
            .unwrap_or(false)
    }

    #[cfg(any(target_arch = "aarch64", test))]
    fn active_resource_authorized_exact(
        &self,
        pid: u32,
        cap: Capability,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        required_rights: u32,
    ) -> bool {
        self.active_resource_authorized_exact_in_scope(pid, cap, authority, required_rights, None)
    }

    fn active_resource_authorized_exact_in_scope(
        &self,
        pid: u32,
        cap: Capability,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        required_rights: u32,
        expected_scope: Option<(NamespaceId, CapabilityDomain)>,
    ) -> bool {
        let Some(table) = self.tables.get(pid_index(pid)) else {
            return false;
        };
        let Some(slot) = table.get(cap.res_id) else {
            return false;
        };
        active_resource_observation_authorized_exact(
            table,
            slot,
            pid,
            cap,
            required_rights,
            expected_scope,
            crate::cap::verify_with_authority(&cap, authority),
        )
    }

    #[cfg(any(target_arch = "aarch64", test))]
    fn sealed_resource_present(&self, pid: u32, res_id: u32) -> bool {
        let Some(table) = self.tables.get(pid_index(pid)) else {
            return false;
        };
        pid != 0
            && table.owner_pid == pid
            && table.phase == CAP_TABLE_SEALED
            && table.contains(res_id)
    }

    fn get(&self, pid: u32, res_id: u32) -> Option<CapSlot> {
        self.table(pid).and_then(|table| table.get(res_id))
    }

    fn snapshot(&self, pid: u32, out: &mut [CapSnapshot]) -> usize {
        self.table(pid)
            .map(|table| table.snapshot(out))
            .unwrap_or(0)
    }

    fn snapshot_owned_v1(
        &self,
        pid: u32,
        capacity: usize,
    ) -> Result<(Vec<CapSnapshot>, usize), CapTableError> {
        let Some(table) = self.table(pid) else {
            return Ok((Vec::new(), 0));
        };
        let total = table.snapshot(&mut []);
        let copied = capacity.min(total).min(MAX_RESIDENT_CAPS_PER_PROC_V1);
        let mut snapshots = Vec::new();
        snapshots
            .try_reserve_exact(copied)
            .map_err(|_| CapTableError)?;
        snapshots.resize(copied, CapSnapshot::default());
        let captured = table.snapshot(&mut snapshots);
        if captured != total {
            cap_table_publication_fail_stop();
        }
        Ok((snapshots, total))
    }

    fn inherit_delegable(&mut self, from: u32, to: u32) -> usize {
        let Some(source_len) = self.table(from).map(|table| table.slots.len()) else {
            return 0;
        };
        if self.table(to).is_none() {
            return 0;
        }
        let mut inherited = 0usize;
        for index in 0..source_len {
            // The complete CapTableSet remains exclusively borrowed. Copy one
            // exact source slot before mutating the destination; no whole RAM
            // table allocation or aliasing snapshot is needed.
            let Some(slot) = self
                .table(from)
                .and_then(|table| table.slots.get(index))
                .copied()
            else {
                return inherited;
            };
            if !slot.valid {
                continue;
            }
            if generic_cap_table_mutation_denied_v1(ResId::new(slot.cap.res_id)) {
                continue;
            }
            let rights = crate::cap::Rights::from_bits_truncate(slot.cap.rights);
            if !rights.contains(crate::cap::Rights::D) {
                continue;
            }
            if self
                .insert(to, slot.cap, slot.namespace, slot.domain)
                .is_ok()
            {
                inherited = inherited.saturating_add(1);
            }
        }
        inherited
    }

    #[cfg(test)]
    fn remove(&mut self, pid: u32, res_id: u32) {
        if let Some(table) = self.table_mut(pid) {
            table.remove(res_id);
        }
    }

    #[cfg(test)]
    fn clear_pid(&mut self, pid: u32) {
        if let Some(table) = self.table_mut(pid) {
            table.clear();
        }
    }
}

fn active_resource_observation_authorized_exact(
    table: &CapTable,
    slot: CapSlot,
    pid: u32,
    cap: Capability,
    required_rights: u32,
    expected_scope: Option<(NamespaceId, CapabilityDomain)>,
    capability_valid: bool,
) -> bool {
    // Snapshot under the existing caller custody; raw fields and this pure
    // decision cannot authenticate a token or extend any guard's lifetime.
    active_resource_observation_core::authorized(
        ResourceObservationV1 {
            owner_pid: table.owner_pid,
            phase: table.phase,
            valid: slot.valid,
            publication_epoch: slot.publication_epoch,
            cap: ResourceTokenV1 {
                res_id: slot.cap.res_id,
                rights: slot.cap.rights,
                mac: slot.cap.mac,
            },
            namespace: slot.namespace.raw(),
            domain: slot.domain.as_raw(),
        },
        pid,
        ResourceTokenV1 {
            res_id: cap.res_id,
            rights: cap.rights,
            mac: cap.mac,
        },
        required_rights,
        expected_scope.map(|(namespace, domain)| (namespace.raw(), domain.as_raw())),
        capability_valid,
    )
}

pub static CAP_TABLES: Mutex<CapTableSet> = Mutex::new(CapTableSet::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CapTablePublicationIdentityV1 {
    owner_pid: u32,
    cap: Capability,
    publication_epoch: u64,
}

impl CapTablePublicationIdentityV1 {
    pub(crate) fn new(owner_pid: u32, cap: Capability, publication_epoch: u64) -> Option<Self> {
        (owner_pid != 0 && cap.res_id != 0 && publication_epoch != 0).then_some(Self {
            owner_pid,
            cap,
            publication_epoch,
        })
    }

    pub(crate) const fn owner_pid(self) -> u32 {
        self.owner_pid
    }

    pub(crate) const fn capability(self) -> Capability {
        self.cap
    }

    pub(crate) const fn publication_epoch(self) -> u64 {
        self.publication_epoch
    }
}

/// Version-bound custody for one CapSlot publication.
///
/// The guard deliberately does not retain `CAP_TABLES`: callers may perform
/// bounded fallible work (for example lease creation and copyout). Commit and
/// rollback reacquire the table and compare the non-cycling publication epoch,
/// so a stale rollback can never remove a later byte-identical capability.
#[must_use = "capability publication must be committed or rolled back"]
pub(crate) struct CapTablePublicationCustodyV1 {
    owner_pid: u32,
    table_index: usize,
    slot_index: usize,
    previous_slot: CapSlot,
    published_slot: CapSlot,
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Thread-transferable, exact resident publication after the one-shot
/// publication operation has completed.
///
/// The operation custody above deliberately remains `!Send`: it may still
/// roll a fallible publication back. This resident owner has crossed that
/// frontier, carries no table guard, and can only revalidate or retire the
/// exact publication epoch. Dropping an active resident owner is an invariant
/// loss rather than an implicit rollback.
#[must_use = "resident capability publication must remain owned until exact retirement"]
pub(crate) struct CapTableResidentPublicationV1 {
    owner_pid: u32,
    table_index: usize,
    slot_index: usize,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "only the Arm64 endpoint withdraws a resident capability"
        )
    )]
    previous_slot: CapSlot,
    published_slot: CapSlot,
    active: bool,
}

impl CapTablePublicationCustodyV1 {
    pub(crate) fn published_capability(&self) -> Capability {
        self.published_slot.cap
    }

    pub(crate) fn identity(&self) -> CapTablePublicationIdentityV1 {
        CapTablePublicationIdentityV1 {
            owner_pid: self.owner_pid,
            cap: self.published_slot.cap,
            publication_epoch: self.published_slot.publication_epoch,
        }
    }

    /// Accept this publication only while the exact epoch remains resident.
    /// A later publication is a typed conflict, never success for this owner.
    pub(crate) fn commit(mut self) -> Result<(), CapTableError> {
        let guard = CAP_TABLES.lock();
        let exact = guard.tables.get(self.table_index).is_some_and(|table| {
            table.owner_pid == self.owner_pid
                && table.phase == CAP_TABLE_ACTIVE
                && table.slots.get(self.slot_index) == Some(&self.published_slot)
        });
        drop(guard);
        self.armed = false;
        exact.then_some(()).ok_or(CapTableError)
    }

    /// Enter the exact rollback suffix while retaining `CAP_TABLES`.
    /// Drop restores the publication; commit leaves the previous slot in
    /// place. This couples a Cap rollback with a resource-local teardown.
    pub(crate) fn begin_rollback(mut self) -> Result<CapTablePublicationRollbackV1, CapTableError> {
        let mut guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get_mut(self.table_index) else {
            self.armed = false;
            return Err(CapTableError);
        };
        if table.owner_pid != self.owner_pid
            || table.phase != CAP_TABLE_ACTIVE
            || table.slots.get(self.slot_index) != Some(&self.published_slot)
        {
            self.armed = false;
            return Err(CapTableError);
        }
        table.slots[self.slot_index] = self.previous_slot;
        self.armed = false;
        Ok(CapTablePublicationRollbackV1 {
            guard,
            table_index: self.table_index,
            slot_index: self.slot_index,
            published_slot: self.published_slot,
            previous_slot: self.previous_slot,
            committed: false,
            _not_send_sync: PhantomData,
        })
    }

    /// Cross the fallible publication frontier into a resident owner which is
    /// safe to retain behind a global lifecycle lock.
    pub(crate) fn into_resident_exact(mut self) -> Result<CapTableResidentPublicationV1, Self> {
        let exact = {
            let guard = CAP_TABLES.lock();
            guard.tables.get(self.table_index).is_some_and(|table| {
                table.owner_pid == self.owner_pid
                    && table.phase == CAP_TABLE_ACTIVE
                    && table.slots.get(self.slot_index) == Some(&self.published_slot)
            })
        };
        if !exact {
            return Err(self);
        }
        self.armed = false;
        Ok(CapTableResidentPublicationV1 {
            owner_pid: self.owner_pid,
            table_index: self.table_index,
            slot_index: self.slot_index,
            previous_slot: self.previous_slot,
            published_slot: self.published_slot,
            active: true,
        })
    }
}

impl CapTableResidentPublicationV1 {
    pub(crate) fn identity(&self) -> CapTablePublicationIdentityV1 {
        CapTablePublicationIdentityV1 {
            owner_pid: self.owner_pid,
            cap: self.published_slot.cap,
            publication_epoch: self.published_slot.publication_epoch,
        }
    }

    pub(crate) fn resident_exact(&self, namespace: NamespaceId) -> bool {
        self.active && {
            let guard = CAP_TABLES.lock();
            guard.tables.get(self.table_index).is_some_and(|table| {
                table.owner_pid == self.owner_pid
                    && table.phase == CAP_TABLE_ACTIVE
                    && table.slots.get(self.slot_index).is_some_and(|slot| {
                        slot == &self.published_slot
                            && slot.valid
                            && slot.namespace == namespace
                            && slot.domain == CapabilityDomain::PID
                    })
            })
        }
    }

    #[cfg(test)]
    pub(crate) fn retire_exact_infallible(mut self, namespace: NamespaceId) {
        let mut guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get_mut(self.table_index) else {
            cap_table_publication_fail_stop();
        };
        if !self.active
            || table.owner_pid != self.owner_pid
            || table.phase != CAP_TABLE_ACTIVE
            || table.slots.get(self.slot_index) != Some(&self.published_slot)
            || self.published_slot.namespace != namespace
            || self.published_slot.domain != CapabilityDomain::PID
        {
            cap_table_publication_fail_stop();
        }
        table.slots[self.slot_index] = self.previous_slot;
        self.active = false;
    }
}

impl Drop for CapTableResidentPublicationV1 {
    fn drop(&mut self) {
        if self.active {
            cap_table_publication_fail_stop();
        }
    }
}

/// Hidden reservation for one future CapSlot publication.
///
/// Unlike `CapTablePublicationCustodyV1`, this owner does not expose a valid
/// slot. It retains the CAP_TABLES guard after validating the exact process
/// generation, destination capacity, and non-cycling publication epoch. The
/// guard is the linear capacity reservation while a bounded coupled operation
/// runs; commit is then an infallible slot write, optionally composed with one
/// exact RES publication custody.
#[must_use = "hidden capability reservation must be committed or released"]
pub(crate) struct CapTableHiddenPublicationReservationV1 {
    guard: Option<MutexGuard<'static, CapTableSet>>,
    owner_pid: u32,
    table_index: usize,
    slot_index: usize,
    previous_slot: CapSlot,
    slot_preparation: Option<CapSlotPreparationV1>,
    reserved_slot: CapSlot,
    next_publication_epoch_after_commit: u64,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTableHiddenPublicationReservationV1 {
    pub(crate) fn reserved_capability(&self) -> Capability {
        self.reserved_slot.cap
    }

    pub(crate) fn commit_infallible(self) {
        self.commit_infallible_with(|| {});
    }

    /// Publish the reserved CapSlot and the exact RES claim that authenticates
    /// it before releasing CAP_TABLES. The typed custody keeps arbitrary
    /// callbacks, allocation, and unrelated lock acquisition out of this
    /// infallible publication suffix.
    pub(crate) fn commit_infallible_with_resource_claim(
        self,
        resource_claim: crate::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) {
        let expected_resource = ResId::new(self.reserved_slot.cap.res_id);
        if resource_claim
            .newly_acquired_authority_exact(expected_resource, self.owner_pid)
            .is_none()
        {
            cap_table_publication_fail_stop();
        }
        self.commit_infallible_with(|| resource_claim.complete_capability_publication());
    }

    fn commit_infallible_with(mut self, complete_authority: impl FnOnce()) {
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        let exact = guard.tables.get(self.table_index).is_some_and(|table| {
            table.owner_pid == self.owner_pid
                && table.phase == CAP_TABLE_ACTIVE
                && self
                    .slot_preparation
                    .as_ref()
                    .is_some_and(|preparation| preparation.still_matches(&table.slots))
        });
        if !exact {
            cap_table_publication_fail_stop();
        }
        if guard.next_publication_epoch != self.reserved_slot.publication_epoch {
            cap_table_publication_fail_stop();
        }
        guard.next_publication_epoch = self.next_publication_epoch_after_commit;
        let preparation = self
            .slot_preparation
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        drop(preparation.install(&mut guard.tables[self.table_index].slots));
        guard.tables[self.table_index].slots[self.slot_index] = self.reserved_slot;
        complete_authority();
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 6 Slice A retains this exact lifecycle publication suffix caller-zero until atomic Slice D"
        )
    )]
    fn commit_retained_infallible_with_resource_pin(
        mut self,
        resource_claim: crate::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) -> (
        CapTablePublicationCustodyV1,
        crate::cap::res_table::ResDependencyPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) {
        let expected_resource = ResId::new(self.reserved_slot.cap.res_id);
        if resource_claim
            .newly_acquired_authority_exact(expected_resource, self.owner_pid)
            .is_none()
        {
            cap_table_publication_fail_stop();
        }
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        let exact = guard.tables.get(self.table_index).is_some_and(|table| {
            table.owner_pid == self.owner_pid
                && table.phase == CAP_TABLE_ACTIVE
                && self
                    .slot_preparation
                    .as_ref()
                    .is_some_and(|preparation| preparation.still_matches(&table.slots))
        });
        if !exact || guard.next_publication_epoch != self.reserved_slot.publication_epoch {
            cap_table_publication_fail_stop();
        }
        guard.next_publication_epoch = self.next_publication_epoch_after_commit;
        let preparation = self
            .slot_preparation
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        drop(preparation.install(&mut guard.tables[self.table_index].slots));
        guard.tables[self.table_index].slots[self.slot_index] = self.reserved_slot;
        let publication = CapTablePublicationCustodyV1 {
            owner_pid: self.owner_pid,
            table_index: self.table_index,
            slot_index: self.slot_index,
            previous_slot: self.previous_slot,
            published_slot: self.reserved_slot,
            armed: true,
            _not_send_sync: PhantomData,
        };
        let resource_pin = resource_claim.complete_publication_with_dependency_pin();
        (publication, resource_pin)
    }
}

/// One private contiguous RAM publication. The global table guard excludes
/// partial observation; every RES claim is checked before the first token is
/// installed. The RAM allocator must retain its backing owner across this
/// suffix, just as the single-slot producer retains its resource owner.
#[must_use = "a RAM batch must publish with all exact claims or remain hidden"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct CapTableHiddenRamBatchReservationV1 {
    guard: MutexGuard<'static, CapTableSet>,
    pid: u32,
    table_index: usize,
    preparation: CapRamBatchPreparationV1,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl CapTableHiddenRamBatchReservationV1 {
    pub(crate) fn commit_with_ram_backing<
        A: crate::memory::ram_resource::RamPageAllocatorV1,
        const N: usize,
    >(
        mut self,
        backing: crate::memory::ram_resource::RamBackingPublicationV1<'_, '_, '_, A, N>,
    ) {
        if backing.len() != self.preparation.len()
            || self.guard.next_publication_epoch != self.preparation.first_epoch()
            || !self
                .guard
                .tables
                .get(self.table_index)
                .is_some_and(|table| {
                    table.owner_pid == self.pid
                        && table.phase == CAP_TABLE_ACTIVE
                        && self.preparation.still_matches(&table.slots)
                })
            || !(0..backing.len()).all(|ordinal| {
                self.preparation.capability(ordinal).is_some_and(|cap| {
                    backing.matches_resource(ordinal, self.pid, ResId::new(cap.res_id))
                })
            })
        {
            cap_table_publication_fail_stop();
        }
        let next_epoch = self.preparation.next_epoch();
        self.preparation
            .install(&mut self.guard.tables[self.table_index].slots);
        self.guard.next_publication_epoch = next_epoch;
        // The backing registry receives every exact allocator/RES pin before
        // the CapTable guard allows a reader to observe any member of the batch.
        backing.commit_with_resident_batch();
    }
}

impl Drop for CapTableHiddenPublicationReservationV1 {
    fn drop(&mut self) {
        // Before commit the table is byte-for-byte unchanged; releasing the
        // exclusive guard is the complete rollback.
        self.guard.take();
    }
}

/// Hidden, exact-S CapSlot reservation for the sole execution-lifecycle
/// binding. Generic capability publication cannot construct this typestate.
#[must_use = "execution-lifecycle binding CapSlot reservation must commit or roll back"]
pub(crate) struct ExecutionLifecycleBindingCapSlotReservationV1 {
    inner: Option<CapTableHiddenPublicationReservationV1>,
    capability: Capability,
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 6 Slice A retains the lifecycle CapSlot namespace caller-zero until atomic Slice D"
        )
    )]
    namespace: NamespaceId,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Retained exact CapSlot publication for one live execution-lifecycle
/// binding. The publication epoch, rather than token bytes alone, identifies
/// the slot that retirement may remove.
#[must_use = "execution-lifecycle binding CapSlot owner must remain retained until exact retirement"]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 6 Slice A retains the lifecycle CapSlot owner caller-zero until atomic Slice D"
    )
)]
pub(crate) struct ExecutionLifecycleBindingCapSlotOwnerV1 {
    publication: Option<CapTableResidentPublicationV1>,
    namespace: NamespaceId,
}

impl ExecutionLifecycleBindingCapSlotReservationV1 {
    pub(crate) const fn capability(&self) -> Capability {
        self.capability
    }

    pub(crate) fn reserved_identity(&self) -> CapTablePublicationIdentityV1 {
        let inner = self
            .inner
            .as_ref()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        CapTablePublicationIdentityV1 {
            owner_pid: inner.owner_pid,
            cap: inner.reserved_slot.cap,
            publication_epoch: inner.reserved_slot.publication_epoch,
        }
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 6 Slice A retains lifecycle CapSlot publication caller-zero until atomic Slice D"
        )
    )]
    pub(crate) fn commit_infallible_with_resource_pin(
        mut self,
        resource_claim: crate::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) -> (
        ExecutionLifecycleBindingCapSlotOwnerV1,
        crate::cap::res_table::ResDependencyPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) {
        let inner = self
            .inner
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        let (publication, resource_pin) =
            inner.commit_retained_infallible_with_resource_pin(resource_claim);
        let publication = publication
            .into_resident_exact()
            .unwrap_or_else(|publication| {
                drop(publication);
                cap_table_publication_fail_stop()
            });
        (
            ExecutionLifecycleBindingCapSlotOwnerV1 {
                publication: Some(publication),
                namespace: self.namespace,
            },
            resource_pin,
        )
    }
}

impl ExecutionLifecycleBindingCapSlotOwnerV1 {
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 6 Slice A retains lifecycle CapSlot identity projection caller-zero until atomic Slice D"
        )
    )]
    pub(crate) fn identity(&self) -> CapTablePublicationIdentityV1 {
        self.publication
            .as_ref()
            .unwrap_or_else(|| cap_table_publication_fail_stop())
            .identity()
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 6 Slice A retains lifecycle CapSlot residency verification caller-zero until atomic Slice D"
        )
    )]
    pub(crate) fn resident_exact(&self) -> bool {
        self.publication
            .as_ref()
            .is_some_and(|publication| publication.resident_exact(self.namespace))
    }

    #[cfg(test)]
    pub(crate) fn retire_exact_infallible(mut self) {
        let publication = self
            .publication
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        publication.retire_exact_infallible(self.namespace);
    }
}

/// Move-only ownership of one exact reserved CapTable generation.
///
/// Drop restores the table to its free state unless this owner publishes the
/// matching initial-image generation or is transferred into cohort custody.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes the move-only CapTable claim origin before the Phase 6 pair compositor consumes it"
    )
)]
#[must_use = "unpublished CapTable generation claim must be retained, transferred, or rolled back"]
pub(crate) struct CapTableUnpublishedGenerationClaimOwnerV1 {
    pid: u32,
    armed: bool,
    #[cfg(any(test, target_arch = "aarch64"))]
    initial_image_binding_issued: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes the move-only CapTable claim origin before the Phase 6 pair compositor consumes it"
    )
)]
impl CapTableUnpublishedGenerationClaimOwnerV1 {
    pub(crate) fn claim_exact(pid: u32) -> Option<Self> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || !CAP_TABLES.lock().claim_generation(pid)
        {
            return None;
        }
        Some(Self {
            pid,
            armed: true,
            #[cfg(any(test, target_arch = "aarch64"))]
            initial_image_binding_issued: false,
            _not_send_sync: PhantomData,
        })
    }

    /// Borrow the actual claim once during initial-image preparation. Rejected
    /// identities do not consume the borrow opportunity or alter the table.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn bind_initial_image_once_exact(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<CapTableUnpublishedGenerationBindingV1<'_>, CapTableError> {
        if self.initial_image_binding_issued
            || identity.full_pid() != self.pid
            || identity.cap_table_owner_generation() != u64::from(self.pid)
            || !self.resident_exact()
        {
            return Err(CapTableError);
        }
        self.initial_image_binding_issued = true;
        Ok(unpublished_generation_binding_from_owner_borrow(
            self,
            identity,
            CapTableUnpublishedGenerationBindingProvenanceV1::Scalar,
        ))
    }

    /// Consume the existing claim at the initial-image compositor's current
    /// CapTable publication point. Failure returns the still-armed owner.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn publish_initial_image_exact(mut self, expected_pid: u32) -> Result<(), Self> {
        if !self.armed
            || self.pid != expected_pid
            || !CAP_TABLES.lock().publish_generation(self.pid)
        {
            return Err(self);
        }
        self.armed = false;
        Ok(())
    }

    pub(crate) fn resident_exact(&self) -> bool {
        if !self.armed {
            return false;
        }
        CAP_TABLES
            .lock()
            .tables
            .get(pid_index(self.pid))
            .is_some_and(|table| {
                table.owner_pid == self.pid
                    && table.phase == CAP_TABLE_RESERVED
                    && table.cohort_root == 0
                    && table.cohort_root_generation == 0
                    && table.cohort_pair_peer_pid == 0
                    && table.cohort_pair_ordinal == CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
            })
    }

    fn rollback_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let rolled_back = CAP_TABLES.lock().rollback_generation_claim(self.pid);
        self.armed = false;
        if !rolled_back {
            cap_table_publication_fail_stop();
        }
    }
}

/// Non-decomposable ownership of two exact reserved CapTable generations.
///
/// The identities are retained in their canonical ordinal order. Neither a
/// scalar owner nor a scalar rollback surface can be projected from this
/// authority.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes the atomic pair claim origin before the exact-N=2 production compositor consumes it"
    )
)]
#[must_use = "paired unpublished CapTable claims must remain owned as one unit"]
pub(crate) struct CapTableUnpublishedGenerationClaimPairOwnerV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86 C3.3b full origin consumes pair claim borrowing; AArch64 remains caller-zero until its Phase 6 construction origin"
    )
)]
impl CapTableUnpublishedGenerationClaimPairOwnerV1 {
    fn identities_match_exact(
        &self,
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
            CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    ) -> bool {
        self.identities == identities
    }

    fn rollback_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = CAP_TABLES.lock();
        let table_indices = self
            .identities
            .map(|identity| pid_index(identity.full_pid()));
        let pair_is_exact = table_indices[0] != table_indices[1]
            && self.identities[0].full_pid() != self.identities[1].full_pid()
            && self.identities[0].root() != self.identities[1].root()
            && (0..CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1).all(|ordinal| {
                guard
                    .tables
                    .get(table_indices[ordinal])
                    .is_some_and(|table| {
                        table.owner_pid == self.identities[ordinal].full_pid()
                            && table.phase == CAP_TABLE_RESERVED
                            && table.protected_endpoint_slot_count == 0
                            && table.cohort_root == 0
                            && table.cohort_root_generation == 0
                            && table.cohort_pair_peer_pid
                                == self.identities[1usize.wrapping_sub(ordinal)].full_pid()
                            && table.cohort_pair_ordinal == ordinal as u8
                            && table.slots.iter().all(|slot| *slot == CapSlot::vacant())
                    })
            });
        if !pair_is_exact {
            self.armed = false;
            cap_table_publication_fail_stop();
        }
        for ordinal in CAP_TABLE_COHORT_PAIR_REVERSE_ORDINALS_V1 {
            let table = &mut guard.tables[table_indices[ordinal]];
            table.clear();
            table.owner_pid = 0;
            table.phase = CAP_TABLE_FREE;
        }
        self.armed = false;
    }

    #[cfg(test)]
    pub(crate) fn resident_exact(&self) -> bool {
        if !self.armed {
            return false;
        }
        let guard = CAP_TABLES.lock();
        (0..CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1).all(|ordinal| {
            let identity = self.identities[ordinal];
            guard
                .tables
                .get(pid_index(identity.full_pid()))
                .is_some_and(|table| {
                    table.owner_pid == identity.full_pid()
                        && table.phase == CAP_TABLE_RESERVED
                        && table.protected_endpoint_slot_count == 0
                        && table.cohort_root == 0
                        && table.cohort_root_generation == 0
                        && table.cohort_pair_peer_pid
                            == self.identities[1usize.wrapping_sub(ordinal)].full_pid()
                        && table.cohort_pair_ordinal == ordinal as u8
                        && table.slots.iter().all(|slot| *slot == CapSlot::vacant())
                })
        })
    }
}

impl Drop for CapTableUnpublishedGenerationClaimPairOwnerV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

/// Atomically claim the exact two CapTable generations for one unpublished
/// process-generation pair.
///
/// Both complete identities and both target tables are validated while one
/// `CAP_TABLES` guard is held. No table is mutated unless both targets are
/// exact-free, after which ordinal 0 and then ordinal 1 are reserved. The
/// returned authority cannot be decomposed into scalar claim owners.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes the atomic pair claim origin before the exact-N=2 production compositor consumes it"
    )
)]
pub(crate) fn claim_unpublished_generation_owner_pair_exact(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
) -> Option<CapTableUnpublishedGenerationClaimPairOwnerV1> {
    let mut guard = CAP_TABLES.lock();
    let pids = [identities[0].full_pid(), identities[1].full_pid()];
    let table_indices = [pid_index(pids[0]), pid_index(pids[1])];
    let identities_are_exact = identities.iter().all(|identity| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
            identity.cap_table_owner_generation(),
        ) == Some(*identity)
    });
    let identities_are_distinct = pids[0] != pids[1]
        && table_indices[0] != table_indices[1]
        && identities[0].root() != identities[1].root();
    let targets_are_exact_free = table_indices.iter().all(|table_index| {
        guard.tables.get(*table_index).is_some_and(|table| {
            table.owner_pid == 0
                && table.phase == CAP_TABLE_FREE
                && table.protected_endpoint_slot_count == 0
                && table.cohort_root == 0
                && table.cohort_root_generation == 0
                && table.cohort_pair_peer_pid == 0
                && table.cohort_pair_ordinal == CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
                && table.slots.iter().all(|slot| *slot == CapSlot::vacant())
        })
    });
    if !identities_are_exact || !identities_are_distinct || !targets_are_exact_free {
        return None;
    }

    for ordinal in CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1 {
        let table = &mut guard.tables[table_indices[ordinal]];
        table.owner_pid = pids[ordinal];
        table.phase = CAP_TABLE_RESERVED;
        table.cohort_pair_peer_pid = pids[1usize.wrapping_sub(ordinal)];
        table.cohort_pair_ordinal = ordinal as u8;
    }
    drop(guard);
    Some(CapTableUnpublishedGenerationClaimPairOwnerV1 {
        identities,
        armed: true,
        _not_send_sync: PhantomData,
    })
}

impl Drop for CapTableUnpublishedGenerationClaimOwnerV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

/// Proof that one exact process-generation owner is still unpublished and
/// owns the matching reserved CapTable generation.
///
/// The borrow is used only during reservation. The resulting batch custody
/// retains the six exact resident slots and publication epochs, so it never
/// degrades into a PID-only marker after this binding is released.
#[must_use = "unpublished CapTable binding must be consumed by a bounded typed reservation"]
pub(crate) struct CapTableUnpublishedGenerationBindingV1<'generation> {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    provenance: CapTableUnpublishedGenerationBindingProvenanceV1,
    _generation_borrow: PhantomData<&'generation ()>,
    _not_send_sync: PhantomData<*mut ()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapTableUnpublishedGenerationBindingProvenanceV1 {
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "x86_64 binds its two initial tables only as a pair"
        )
    )]
    Scalar,
    Pair {
        peer_pid: u32,
        ordinal: u8,
    },
}

impl CapTableUnpublishedGenerationBindingV1<'_> {
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) const fn owner_pid(&self) -> u32 {
        self.identity.full_pid()
    }

    pub(crate) fn remains_exact_unpublished(&self) -> bool {
        match self.provenance {
            CapTableUnpublishedGenerationBindingProvenanceV1::Scalar => {
                generation_claim_is_exact(self.owner_pid())
            }
            CapTableUnpublishedGenerationBindingProvenanceV1::Pair { peer_pid, ordinal } => {
                pair_generation_claim_member_is_exact(self.identity, peer_pid, ordinal)
            }
        }
    }

    /// Verify that both bindings are the complementary members of one exact
    /// non-decomposable pair claim.
    ///
    /// Independent scalar claims and bindings borrowed from different pair
    /// owners must never be combined into protected-endpoint construction
    /// authority, even when every individual CapTable reservation remains
    /// exact.
    pub(crate) fn remains_exact_unpublished_pair_with(&self, peer: &Self) -> bool {
        let (
            CapTableUnpublishedGenerationBindingProvenanceV1::Pair {
                peer_pid: self_peer_pid,
                ordinal: self_ordinal,
            },
            CapTableUnpublishedGenerationBindingProvenanceV1::Pair {
                peer_pid: peer_peer_pid,
                ordinal: peer_ordinal,
            },
        ) = (self.provenance, peer.provenance)
        else {
            return false;
        };
        let self_ordinal = usize::from(self_ordinal);
        let peer_ordinal = usize::from(peer_ordinal);
        self.owner_pid() != peer.owner_pid()
            && pid_index(self.owner_pid()) != pid_index(peer.owner_pid())
            && self_peer_pid == peer.owner_pid()
            && peer_peer_pid == self.owner_pid()
            && self_ordinal < CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1
            && peer_ordinal == 1usize.wrapping_sub(self_ordinal)
            && self.remains_exact_unpublished()
            && peer.remains_exact_unpublished()
    }
}

fn unpublished_generation_binding_from_owner_borrow<'claim, Owner>(
    _owner: &'claim Owner,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    provenance: CapTableUnpublishedGenerationBindingProvenanceV1,
) -> CapTableUnpublishedGenerationBindingV1<'claim> {
    CapTableUnpublishedGenerationBindingV1 {
        identity,
        provenance,
        _generation_borrow: PhantomData,
        _not_send_sync: PhantomData,
    }
}

#[derive(Clone, Copy)]
struct CapTableUnpublishedEndpointTargetPreflightV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    table_index: usize,
    valid_slot_count: u16,
    protected_endpoint_slot_count: u8,
}

/// Mutation-zero paired-capacity proof captured before endpoint construction
/// allocates RES objects, EventTx slots, mapping effects, or registry entries.
#[must_use = "paired CapTable preflight must be consumed by the exact reservation"]
pub(crate) struct CapTableUnpublishedEndpointPairPreflightV1 {
    targets: [CapTableUnpublishedEndpointTargetPreflightV1; 2],
    next_publication_epoch: u64,
    _not_send_sync: PhantomData<*mut ()>,
}

pub(crate) fn preflight_unpublished_protected_endpoint_pair_exact(
    producer: &CapTableUnpublishedGenerationBindingV1<'_>,
    consumer: &CapTableUnpublishedGenerationBindingV1<'_>,
) -> Result<CapTableUnpublishedEndpointPairPreflightV1, CapTableError> {
    let producer_index = pid_index(producer.owner_pid());
    let consumer_index = pid_index(consumer.owner_pid());
    if producer.owner_pid() == consumer.owner_pid()
        || producer_index == consumer_index
        || !producer.remains_exact_unpublished()
        || !consumer.remains_exact_unpublished()
    {
        return Err(CapTableError);
    }
    let guard = CAP_TABLES.lock();
    let inspect = |binding: &CapTableUnpublishedGenerationBindingV1<'_>,
                   table_index: usize|
     -> Option<CapTableUnpublishedEndpointTargetPreflightV1> {
        let table = guard.tables.get(table_index)?;
        let valid_slot_count =
            u16::try_from(table.slots.control.iter().filter(|slot| slot.valid).count()).ok()?;
        let free_slot_count = MAX_CAPS_PER_PROC - usize::from(valid_slot_count);
        if table.owner_pid != binding.owner_pid()
            || table.phase != CAP_TABLE_RESERVED
            || free_slot_count < PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1
            || usize::from(table.protected_endpoint_slot_count)
                + PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1
                > abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
        {
            return None;
        }
        Some(CapTableUnpublishedEndpointTargetPreflightV1 {
            identity: binding.identity(),
            table_index,
            valid_slot_count,
            protected_endpoint_slot_count: table.protected_endpoint_slot_count,
        })
    };
    let producer_target = inspect(producer, producer_index).ok_or(CapTableError)?;
    let consumer_target = inspect(consumer, consumer_index).ok_or(CapTableError)?;
    Ok(CapTableUnpublishedEndpointPairPreflightV1 {
        targets: [producer_target, consumer_target],
        next_publication_epoch: guard.next_publication_epoch,
        _not_send_sync: PhantomData,
    })
}

/// Borrow-bind the exact move-only CapTable claim to one unpublished
/// generation identity. Raw PID values and copied identities alone cannot
/// construct this proof.
#[cfg(test)]
pub(crate) fn bind_unpublished_generation_claim_exact<'claim>(
    owner: &'claim CapTableUnpublishedGenerationClaimOwnerV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Result<CapTableUnpublishedGenerationBindingV1<'claim>, CapTableError> {
    if identity.full_pid() != owner.pid
        || identity.cap_table_owner_generation() != u64::from(owner.pid)
        || !owner.resident_exact()
    {
        return Err(CapTableError);
    }
    Ok(unpublished_generation_binding_from_owner_borrow(
        owner,
        identity,
        CapTableUnpublishedGenerationBindingProvenanceV1::Scalar,
    ))
}

/// Borrow-bind both exact claims without projecting scalar claim ownership.
///
/// The supplied identities must preserve the pair owner's canonical ordinal
/// order; reordered identities are rejected before either binding is created.
#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86 C3.3b full origin consumes pair claim borrowing; AArch64 remains caller-zero until its Phase 6 construction origin"
    )
)]
pub(crate) fn bind_unpublished_generation_claim_pair_exact<'claim>(
    owner: &'claim CapTableUnpublishedGenerationClaimPairOwnerV1,
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
) -> Result<
    [CapTableUnpublishedGenerationBindingV1<'claim>; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    CapTableError,
> {
    if !owner.armed || !owner.identities_match_exact(identities) {
        return Err(CapTableError);
    }
    let guard = CAP_TABLES.lock();
    let exact = (0..CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1).all(|ordinal| {
        let identity = identities[ordinal];
        identity.cap_table_owner_generation() == u64::from(identity.full_pid())
            && guard
                .tables
                .get(pid_index(identity.full_pid()))
                .is_some_and(|table| {
                    table.owner_pid == identity.full_pid()
                        && table.phase == CAP_TABLE_RESERVED
                        && table.protected_endpoint_slot_count == 0
                        && table.cohort_root == 0
                        && table.cohort_root_generation == 0
                        && table.cohort_pair_peer_pid
                            == identities[1usize.wrapping_sub(ordinal)].full_pid()
                        && table.cohort_pair_ordinal == ordinal as u8
                        && table.slots.iter().all(|slot| *slot == CapSlot::vacant())
                })
    });
    if !exact {
        return Err(CapTableError);
    }
    Ok(core::array::from_fn(|ordinal| {
        unpublished_generation_binding_from_owner_borrow(
            owner,
            identities[ordinal],
            CapTableUnpublishedGenerationBindingProvenanceV1::Pair {
                peer_pid: identities[1usize.wrapping_sub(ordinal)].full_pid(),
                ordinal: ordinal as u8,
            },
        )
    }))
}

/// Initial-image export CapSlots are created only from the live registry and
/// EventTx preparation owners. Generic protected-resource insertion stays closed.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) mod initial_export {
    use super::*;
    use crate::cap::res_table::{
        RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
    };
    use crate::event::tx::initial_image_pair::InitialImageLocalEventPairCreationV1;
    use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
    use crate::protected_endpoint::initial_export::InitialImageExportProjectionReservationV1;

    const CAP_COUNT: usize = abi::initial_image_export::INITIAL_IMAGE_EXPORT_CAP_COUNT_V1;
    const _: [(); 3] = [(); CAP_COUNT];

    #[derive(Clone, Copy)]
    struct ExactExportSlotsV1 {
        identity: UnpublishedGenerationIdentityV1,
        slot_indices: [usize; CAP_COUNT],
        previous_slots: [CapSlot; CAP_COUNT],
        published_slots: [CapSlot; CAP_COUNT],
        authorities: [ResAuthoritySnapshotV1; CAP_COUNT],
    }

    impl ExactExportSlotsV1 {
        fn table_matches(&self, table: &CapTable, phase: u8) -> bool {
            table.owner_pid == self.identity.full_pid()
                && table.phase == phase
                && table.cohort_root == 0
                && table.cohort_root_generation == 0
                && table.cohort_pair_peer_pid == 0
                && table.cohort_pair_ordinal == CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
                && table.protected_endpoint_slot_count == 0
        }

        fn slots_match(&self, table: &CapTable, slots: &[CapSlot; CAP_COUNT]) -> bool {
            self.slot_indices
                .iter()
                .zip(slots)
                .all(|(index, slot)| table.slots.get(*index) == Some(slot))
        }
    }

    /// Holds the one CapTable lock and borrows all three real resource owners.
    /// No slot or publication epoch is changed until the bounded commit.
    #[must_use = "initial export CapSlots must be committed together or released"]
    pub(crate) struct InitialImageExportCapReservationV1<'preparation> {
        guard: Option<MutexGuard<'static, CapTableSet>>,
        slots: ExactExportSlotsV1,
        next_epoch: u64,
        _preparation: PhantomData<&'preparation ()>,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl InitialImageExportCapReservationV1<'_> {
        pub(crate) fn commit_hidden_infallible(mut self) -> InitialImageExportCapOwnerV1 {
            let mut guard = self
                .guard
                .take()
                .unwrap_or_else(|| cap_table_publication_fail_stop());
            let table = &guard.tables[pid_index(self.slots.identity.full_pid())];
            if !self.slots.table_matches(table, CAP_TABLE_RESERVED)
                || !self.slots.slots_match(table, &self.slots.previous_slots)
                || guard.next_publication_epoch != self.slots.published_slots[0].publication_epoch
            {
                cap_table_publication_fail_stop();
            }
            guard.next_publication_epoch = self.next_epoch;
            let table = &mut guard.tables[pid_index(self.slots.identity.full_pid())];
            for index in 0..CAP_COUNT {
                table.slots[self.slots.slot_indices[index]] = self.slots.published_slots[index];
            }
            drop(guard);
            InitialImageExportCapOwnerV1 {
                slots: self.slots,
                phase: CapTableUnpublishedBatchPhaseV1::Hidden,
                terminal: false,
                _not_send_sync: PhantomData,
            }
        }
    }

    impl Drop for InitialImageExportCapReservationV1<'_> {
        fn drop(&mut self) {
            self.guard.take();
        }
    }

    /// Retains the exact three slots and non-cycling publication epochs.
    /// The enclosing export owner separately retains the actual RES pins.
    #[must_use = "initial export CapSlots must retain their exact publication owner"]
    pub(crate) struct InitialImageExportCapOwnerV1 {
        slots: ExactExportSlotsV1,
        phase: CapTableUnpublishedBatchPhaseV1,
        terminal: bool,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl InitialImageExportCapOwnerV1 {
        pub(crate) fn capabilities(&self) -> [Capability; CAP_COUNT] {
            self.slots.published_slots.map(|slot| slot.cap)
        }

        #[cfg(test)]
        pub(crate) fn resident_exact(&self, expected: UnpublishedGenerationIdentityV1) -> bool {
            if self.terminal || self.slots.identity != expected {
                return false;
            }
            let guard = CAP_TABLES.lock();
            let Some(table) = guard.tables.get(pid_index(expected.full_pid())) else {
                return false;
            };
            matches!(table.phase, CAP_TABLE_RESERVED | CAP_TABLE_ACTIVE)
                && self.slots.table_matches(table, table.phase)
                && self.slots.slots_match(table, &self.slots.published_slots)
        }

        /// Infallible publication suffix preparation only. This owner phase
        /// opens no table, execution admission, or additional publication word.
        pub(crate) fn mark_visible_retained(
            &mut self,
            expected: UnpublishedGenerationIdentityV1,
        ) -> Result<(), CapTableError> {
            if self.terminal
                || self.phase != CapTableUnpublishedBatchPhaseV1::Hidden
                || self.slots.identity != expected
            {
                return Err(CapTableError);
            }
            let guard = CAP_TABLES.lock();
            let table = &guard.tables[pid_index(expected.full_pid())];
            if !self.slots.table_matches(table, CAP_TABLE_RESERVED)
                || !self.slots.slots_match(table, &self.slots.published_slots)
                || self
                    .slots
                    .published_slots
                    .iter()
                    .zip(self.slots.authorities)
                    .any(|(slot, authority)| {
                        crate::RES_TABLE.authority_snapshot_of(ResId::new(slot.cap.res_id))
                            != Some(authority)
                            || !crate::cap::verify_with_authority(&slot.cap, authority)
                    })
            {
                return Err(CapTableError);
            }
            self.phase = CapTableUnpublishedBatchPhaseV1::VisibleRetained;
            Ok(())
        }

        // Pure exact-slot predicate. The production entry below also requires
        // the actual bundle's closed Proc/admission retirement permit.
        pub(super) fn terminal_table_matches_exact(
            &self,
            table: &CapTable,
            expected: UnpublishedGenerationIdentityV1,
            capabilities: [Capability; CAP_COUNT],
        ) -> bool {
            !self.terminal
                && self.phase == CapTableUnpublishedBatchPhaseV1::VisibleRetained
                && self.slots.identity == expected
                && self.capabilities() == capabilities
                && self.slots.table_matches(table, CAP_TABLE_ACTIVE)
                && self.slots.slots_match(table, &self.slots.published_slots)
                && self.slots.published_slots.iter().all(|published| {
                    table
                        .slots
                        .iter()
                        .filter(|slot| slot.valid && slot.cap.res_id == published.cap.res_id)
                        .count()
                        == 1
                })
                && table.slots.iter().enumerate().all(|(index, slot)| {
                    !slot.valid
                        || !generic_cap_table_mutation_denied_v1(ResId::new(slot.cap.res_id))
                        || self.slots.slot_indices.contains(&index)
                })
        }

        #[cfg(all(not(test), target_arch = "aarch64"))]
        pub(crate) fn prepare_generation_terminal_exact(
            &self,
            permit: &crate::protected_endpoint::initial_export::InitialImageExportRetirementPermitV1<'_>,
        ) -> Result<CapTableGenerationTerminalSealV1<1>, CapTableError> {
            let expected = permit.generation_identity();
            let address = permit.address_identity();
            if address.pid != expected.full_pid()
                || address.root != expected.root()
                || address.address_revision == 0
                || !permit.closure_is_current_exact()
            {
                return Err(CapTableError);
            }
            let events = permit.event_capabilities();
            let capabilities = [permit.projection_capability(), events[0], events[1]];
            let members = crate::sched::execution_retirement_core::ExactPidSetV1::from_sorted(&[
                expected.full_pid(),
            ])
            .map_err(|_| CapTableError)?;
            let mut guard = CAP_TABLES.lock();
            let table = guard
                .tables
                .get_mut(pid_index(expected.full_pid()))
                .ok_or(CapTableError)?;
            if !self.terminal_table_matches_exact(table, expected, capabilities) {
                return Err(CapTableError);
            }
            table.phase = CAP_TABLE_SEALED;
            Ok(CapTableGenerationTerminalSealV1 {
                members,
                armed: true,
            })
        }

        fn rollback_hidden_in_place(&mut self) {
            if self.terminal {
                return;
            }
            let mut guard = CAP_TABLES.lock();
            let table = &mut guard.tables[pid_index(self.slots.identity.full_pid())];
            if self.phase != CapTableUnpublishedBatchPhaseV1::Hidden
                || !self.slots.table_matches(table, CAP_TABLE_RESERVED)
                || !self.slots.slots_match(table, &self.slots.published_slots)
            {
                cap_table_publication_fail_stop();
            }
            for index in (0..CAP_COUNT).rev() {
                table.slots[self.slots.slot_indices[index]] = self.slots.previous_slots[index];
            }
            self.terminal = true;
        }
    }

    impl Drop for InitialImageExportCapOwnerV1 {
        fn drop(&mut self) {
            if self.terminal {
                return;
            }
            match self.phase {
                CapTableUnpublishedBatchPhaseV1::Hidden => self.rollback_hidden_in_place(),
                CapTableUnpublishedBatchPhaseV1::VisibleRetained => {
                    cap_table_publication_fail_stop()
                }
            }
        }
    }

    pub(crate) fn reserve_initial_image_export_caps_exact<'preparation>(
        binding: &'preparation CapTableUnpublishedGenerationBindingV1<'_>,
        projection: &'preparation InitialImageExportProjectionReservationV1,
        events: &'preparation InitialImageLocalEventPairCreationV1<'_, '_>,
        namespace: NamespaceId,
    ) -> Result<InitialImageExportCapReservationV1<'preparation>, CapTableError> {
        if projection.object_kind() != 3 || projection.generation_identity() != binding.identity() {
            return Err(CapTableError);
        }
        reserve_from_claims_exact(
            binding,
            projection.capability(),
            projection.claim(),
            events,
            namespace,
        )
    }

    // Private adapter also exercised with real claims by the same-file host
    // tests. Production can enter only through the kind-3 registry owner above.
    pub(super) fn reserve_from_claims_exact<'preparation>(
        binding: &'preparation CapTableUnpublishedGenerationBindingV1<'_>,
        projection: Capability,
        projection_claim: &'preparation ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
        events: &'preparation InitialImageLocalEventPairCreationV1<'_, '_>,
        namespace: NamespaceId,
    ) -> Result<InitialImageExportCapReservationV1<'preparation>, CapTableError> {
        if !binding.remains_exact_unpublished()
            || !generation_claim_is_exact(binding.owner_pid())
            || events.identity() != binding.identity()
            || namespace.is_unbound()
            || ResId::new(projection.res_id).ty()
                != abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
            || projection.rights != abi::capability::Rights::R.bits()
        {
            return Err(CapTableError);
        }
        let projection_authority = projection_claim
            .newly_acquired_authority_exact(ResId::new(projection.res_id), binding.owner_pid())
            .ok_or(CapTableError)?;
        let event_projections = events.projections_exact().ok_or(CapTableError)?;
        let caps = [projection, event_projections[0].0, event_projections[1].0];
        let authorities = [
            projection_authority,
            event_projections[0].2,
            event_projections[1].2,
        ];
        if caps.iter().enumerate().any(|(index, cap)| {
            caps[..index].iter().any(|prior| prior.res_id == cap.res_id)
                || authorities[index].meta.owner != binding.owner_pid()
                || !crate::cap::verify_with_authority(cap, authorities[index])
                || (index != 0
                    && (ResId::new(cap.res_id).ty() != abi::capability::EVENT_TX_RESOURCE_TYPE_V1
                        || cap.rights
                            != (abi::capability::Rights::R
                                | abi::capability::Rights::W
                                | abi::capability::Rights::S)
                                .bits()))
        }) {
            return Err(CapTableError);
        }
        let guard = CAP_TABLES.lock();
        let table = guard
            .tables
            .get(pid_index(binding.owner_pid()))
            .ok_or(CapTableError)?;
        if table.owner_pid != binding.owner_pid()
            || table.phase != CAP_TABLE_RESERVED
            || table.cohort_root != 0
            || table.cohort_root_generation != 0
            || table.cohort_pair_peer_pid != 0
            || table.cohort_pair_ordinal != CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
            || table.protected_endpoint_slot_count != 0
            || table.slots.iter().any(|slot| {
                slot.valid
                    && (generic_cap_table_mutation_denied_v1(ResId::new(slot.cap.res_id))
                        || caps.iter().any(|cap| cap.res_id == slot.cap.res_id))
            })
        {
            return Err(CapTableError);
        }
        let first_epoch = guard.next_publication_epoch;
        let next_epoch = first_epoch
            .checked_add(CAP_COUNT as u64)
            .filter(|_| first_epoch != 0)
            .ok_or(CapTableError)?;
        let mut slot_indices = [usize::MAX; CAP_COUNT];
        let mut found = 0;
        for (index, slot) in table.slots.control.iter().enumerate() {
            if !slot.valid {
                slot_indices[found] = index;
                found += 1;
                if found == CAP_COUNT {
                    break;
                }
            }
        }
        if found != CAP_COUNT {
            return Err(CapTableError);
        }
        let previous_slots = slot_indices.map(|index| table.slots[index]);
        let published_slots = core::array::from_fn(|index| CapSlot {
            cap: caps[index],
            namespace,
            domain: CapabilityDomain::PID,
            publication_epoch: first_epoch + index as u64,
            valid: true,
        });
        Ok(InitialImageExportCapReservationV1 {
            guard: Some(guard),
            slots: ExactExportSlotsV1 {
                identity: binding.identity(),
                slot_indices,
                previous_slots,
                published_slots,
                authorities,
            },
            next_epoch,
            _preparation: PhantomData,
            _not_send_sync: PhantomData,
        })
    }
}

/// One target-specific capability projection accepted by the unpublished
/// exact-six constructor. The authority snapshot binds the capability MAC to
/// the live RES generation/incarnation without requiring the target to own
/// that resource.
#[derive(Clone, Copy)]
pub(crate) struct CapTableUnpublishedProjectionV1 {
    cap: Capability,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    namespace: NamespaceId,
    domain: CapabilityDomain,
}

impl CapTableUnpublishedProjectionV1 {
    pub(crate) fn new(
        cap: Capability,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        namespace: NamespaceId,
        domain: CapabilityDomain,
    ) -> Option<Self> {
        (cap.res_id != 0 && crate::cap::verify_with_authority(&cap, authority)).then_some(Self {
            cap,
            authority,
            namespace,
            domain,
        })
    }

    #[cfg(test)]
    pub(crate) const fn capability(self) -> Capability {
        self.cap
    }
}

const PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1: usize =
    abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1;
const _: [(); 6] = [(); PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapTableUnpublishedBatchPhaseV1 {
    Hidden,
    VisibleRetained,
}

#[derive(Clone, Copy)]
struct CapTableUnpublishedExactSixTargetV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    table_index: usize,
    slot_indices: [usize; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
    previous_slots: [CapSlot; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
    published_slots: [CapSlot; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
    authorities: [crate::cap::res_table::ResAuthoritySnapshotV1;
        PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
}

impl CapTableUnpublishedExactSixTargetV1 {
    const fn owner_pid(self) -> u32 {
        self.identity.full_pid()
    }
}

/// Correlation-only evidence that one retained exact-six projection still
/// names the same live CapSlots and RES authentication incarnations.
///
/// This witness deliberately carries no capability, slot index, namespace, or
/// RES authority snapshot. It cannot authorize a capability operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CapTableProtectedEndpointLocalProjectionWitnessV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    target_index: u8,
    residency_digest: [u8; 32],
}

/// Copy-only observation needed to revalidate one activated endpoint pair.
///
/// This snapshot is not CapTable or RES custody.  Its fields are private and
/// every use reacquires `CAP_TABLES`, rechecks the exact live slots and cohort
/// roots, and compares each current RES authority incarnation before producing
/// correlation evidence.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CapTableProtectedEndpointActivationSnapshotV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    slot_indices: [[usize; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    publications: [[CapTablePublicationIdentityV1; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    namespaces: [[NamespaceId; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    domains: [[CapabilityDomain; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    authorities: [[crate::cap::res_table::ResAuthoritySnapshotV1;
        PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    endpoint_set_digest: [u8; 32],
}

impl CapTableProtectedEndpointActivationSnapshotV1 {
    pub(crate) const fn identities(
        self,
    ) -> [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1] {
        self.identities
    }

    /// Revalidate the exact live pair and one ordered local projection.
    ///
    /// A copied token, publication epoch, or RES authority snapshot cannot
    /// satisfy this method after any slot, cohort, or authority-incarnation
    /// drift because all three registries are observed again on every call.
    pub(crate) fn revalidate_local_projection_exact(
        &self,
        target_index: usize,
        expected_tokens: &[Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
    ) -> Option<CapTableProtectedEndpointLocalProjectionWitnessV1> {
        self.revalidate_local_projection_with_authority_exact(
            target_index,
            expected_tokens,
            |resource, authority| {
                crate::RES_TABLE.authority_snapshot_of(resource) == Some(authority)
            },
        )
    }

    fn revalidate_local_projection_with_authority_exact(
        &self,
        target_index: usize,
        expected_tokens: &[Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        mut authority_matches: impl FnMut(ResId, crate::cap::res_table::ResAuthoritySnapshotV1) -> bool,
    ) -> Option<CapTableProtectedEndpointLocalProjectionWitnessV1> {
        let target_ordinal = u8::try_from(target_index).ok()?;
        let peer_index =
            CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1.checked_sub(target_index.checked_add(1)?)?;
        let identity = *self.identities.get(target_index)?;
        let guard = CAP_TABLES.lock();
        let pair = cap_table_cohort_pair_projection_v1(&guard, self.identities)?;
        if self.endpoint_set_digest == [0; 32]
            || !cap_table_cohort_pair_preflight_is_exact_v1(&pair, CAP_TABLE_ACTIVE)
            || pair[target_index].table.cohort_pair_peer_pid
                != self.identities[peer_index].full_pid()
            || pair[peer_index].table.cohort_pair_peer_pid != identity.full_pid()
            || expected_tokens
                .iter()
                .enumerate()
                .any(|(index, token)| expected_tokens[..index].contains(token))
        {
            return None;
        }
        for ordinal in 0..CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1 {
            if pair[ordinal].identity != self.identities[ordinal]
                || pair[ordinal].table_index != pid_index(self.identities[ordinal].full_pid())
                || pair[ordinal].table.cohort_pair_ordinal != ordinal as u8
            {
                return None;
            }
        }
        let table = pair[target_index].table;
        for slot_ordinal in 0..PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
            let slot_index = self.slot_indices[target_index][slot_ordinal];
            let publication = self.publications[target_index][slot_ordinal];
            let authority = self.authorities[target_index][slot_ordinal];
            let live_slot = *table.slots.get(slot_index)?;
            let resource = ResId::new(publication.capability().res_id);
            if self.slot_indices[target_index][..slot_ordinal].contains(&slot_index)
                || publication.owner_pid() != identity.full_pid()
                || publication.capability() != expected_tokens[slot_ordinal]
                || !live_slot.valid
                || live_slot.cap != publication.capability()
                || live_slot.publication_epoch != publication.publication_epoch()
                || live_slot.namespace != self.namespaces[target_index][slot_ordinal]
                || live_slot.domain != self.domains[target_index][slot_ordinal]
                || live_slot.namespace.is_unbound()
                || live_slot.domain != CapabilityDomain::PID
                || table
                    .slots
                    .iter()
                    .filter(|candidate| {
                        candidate.valid && candidate.cap.res_id == live_slot.cap.res_id
                    })
                    .count()
                    != 1
                || !authority_matches(resource, authority)
                || !crate::cap::verify_with_authority(&live_slot.cap, authority)
            {
                return None;
            }
        }

        let mut hasher = Sha256::new();
        hasher.update(PROTECTED_ENDPOINT_LOCAL_RESIDENCY_DIGEST_DOMAIN_V1);
        hasher.update(self.endpoint_set_digest);
        hasher.update(
            u16::try_from(CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1)
                .ok()?
                .to_le_bytes(),
        );
        for (ordinal, entry) in pair.iter().enumerate() {
            let pair_identity = self.identities[ordinal];
            hasher.update(u16::try_from(ordinal).ok()?.to_le_bytes());
            hasher.update(pair_identity.full_pid().to_le_bytes());
            hasher.update(pair_identity.root().to_le_bytes());
            hasher.update(pair_identity.root_generation().to_le_bytes());
            hasher.update(pair_identity.cap_table_owner_generation().to_le_bytes());
            hasher.update(u32::try_from(entry.table_index).ok()?.to_le_bytes());
            hasher.update(entry.table.cohort_pair_peer_pid.to_le_bytes());
            hasher.update([entry.table.cohort_pair_ordinal]);
        }
        hasher.update([target_ordinal]);
        hasher.update(identity.full_pid().to_le_bytes());
        hasher.update(identity.root().to_le_bytes());
        hasher.update(identity.root_generation().to_le_bytes());
        hasher.update(identity.cap_table_owner_generation().to_le_bytes());
        for slot_ordinal in 0..PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
            let slot_index = self.slot_indices[target_index][slot_ordinal];
            let live_slot = table.slots[slot_index];
            let authority = self.authorities[target_index][slot_ordinal];
            hasher.update((slot_ordinal as u16).to_le_bytes());
            hasher.update(u32::try_from(slot_index).ok()?.to_le_bytes());
            hasher.update(live_slot.cap.res_id.to_le_bytes());
            hasher.update(live_slot.cap.rights.to_le_bytes());
            hasher.update(live_slot.cap.mac.to_le_bytes());
            hasher.update(live_slot.namespace.raw().to_le_bytes());
            hasher.update(live_slot.domain.as_raw().to_le_bytes());
            hasher.update(live_slot.publication_epoch.to_le_bytes());
            hasher.update([u8::from(live_slot.valid)]);
            hasher.update(authority.meta.owner.to_le_bytes());
            hasher.update(authority.meta.generation.to_le_bytes());
            hasher.update([authority.meta.key_id]);
            hasher.update(authority.meta.expiry.to_le_bytes());
            hasher.update(authority.incarnation.to_le_bytes());
        }
        let residency_digest: [u8; 32] = hasher.finalize().into();
        (residency_digest != [0; 32]).then_some(CapTableProtectedEndpointLocalProjectionWitnessV1 {
            identity,
            target_index: target_ordinal,
            residency_digest,
        })
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 retains correlation accessors before the Phase 6 local bind caller is connected"
    )
)]
impl CapTableProtectedEndpointLocalProjectionWitnessV1 {
    pub(crate) const fn identity(
        self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) const fn target_index(self) -> u8 {
        self.target_index
    }

    pub(crate) const fn residency_digest(self) -> [u8; 32] {
        self.residency_digest
    }
}

/// One guard-held reservation for both six-slot target projections.
///
/// The producer and consumer tables are inspected under the same global guard.
/// Every capacity, shape, authority, epoch, and identity check therefore
/// finishes before the first CapSlot or counter mutation; a five-slot target
/// cannot leave a partially staged peer.
#[must_use = "the paired exact-six reservation must commit or release its guard"]
pub(crate) struct CapTableUnpublishedEndpointPairReservationV1 {
    guard: Option<MutexGuard<'static, CapTableSet>>,
    targets: [CapTableUnpublishedExactSixTargetV1; 2],
    next_publication_epoch_after_commit: u64,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTableUnpublishedEndpointPairReservationV1 {
    pub(crate) fn commit_hidden_infallible(mut self) -> CapTableUnpublishedEndpointPairCustodyV1 {
        let mut guard = self
            .guard
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        let exact_tables = self.targets.iter().all(|target| {
            guard.tables.get(target.table_index).is_some_and(|table| {
                table.owner_pid == target.owner_pid()
                    && table.phase == CAP_TABLE_RESERVED
                    && target.identity.cap_table_owner_generation()
                        == u64::from(target.owner_pid())
                    && usize::from(table.protected_endpoint_slot_count)
                        + PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1
                        <= abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
                    && target
                        .slot_indices
                        .iter()
                        .zip(target.previous_slots.iter())
                        .all(|(index, previous)| table.slots.get(*index) == Some(previous))
            })
        });
        if !exact_tables
            || guard.next_publication_epoch != self.targets[0].published_slots[0].publication_epoch
        {
            cap_table_publication_fail_stop();
        }
        guard.next_publication_epoch = self.next_publication_epoch_after_commit;
        for target in self.targets {
            let table = &mut guard.tables[target.table_index];
            for index in 0..PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
                table.slots[target.slot_indices[index]] = target.published_slots[index];
            }
            table.protected_endpoint_slot_count = table
                .protected_endpoint_slot_count
                .checked_add(PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 as u8)
                .unwrap_or_else(|| cap_table_publication_fail_stop());
        }
        drop(guard);
        CapTableUnpublishedEndpointPairCustodyV1 {
            targets: self.targets,
            endpoint_set_digest: None,
            phase: CapTableUnpublishedBatchPhaseV1::Hidden,
            terminal: false,
            _not_send_sync: PhantomData,
        }
    }
}

impl Drop for CapTableUnpublishedEndpointPairReservationV1 {
    fn drop(&mut self) {
        self.guard.take();
    }
}

/// Actual custody for both exact-six CapSlot batches.
///
/// It retains both full generation identities, including root and root
/// generation, and never exposes independently droppable per-target custody.
/// Hidden rollback removes all twelve slots under one guard in reverse order.
#[must_use = "paired exact-six custody must roll back, remain retained, or enter poison"]
pub(crate) struct CapTableUnpublishedEndpointPairCustodyV1 {
    targets: [CapTableUnpublishedExactSixTargetV1; 2],
    endpoint_set_digest: Option<[u8; 32]>,
    phase: CapTableUnpublishedBatchPhaseV1,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTableUnpublishedEndpointPairCustodyV1 {
    pub(crate) const fn identities(
        &self,
    ) -> [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2] {
        [self.targets[0].identity, self.targets[1].identity]
    }

    pub(crate) fn producer_capabilities(
        &self,
    ) -> [Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1] {
        core::array::from_fn(|index| self.targets[0].published_slots[index].cap)
    }

    pub(crate) fn consumer_capabilities(
        &self,
    ) -> [Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1] {
        core::array::from_fn(|index| self.targets[1].published_slots[index].cap)
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains protected-endpoint projections for the Phase 6 atomic production origin"
        )
    )]
    pub(crate) fn publication_identities(
        &self,
    ) -> [[CapTablePublicationIdentityV1; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1]; 2] {
        core::array::from_fn(|target_index| {
            let target = self.targets[target_index];
            core::array::from_fn(|slot_index| CapTablePublicationIdentityV1 {
                owner_pid: target.owner_pid(),
                cap: target.published_slots[slot_index].cap,
                publication_epoch: target.published_slots[slot_index].publication_epoch,
            })
        })
    }

    /// Capture immutable activation correlation only after both cohort tables
    /// are fully materialized but while the common selector still hides them.
    /// The copied snapshot carries no custody and cannot become usable until
    /// the selector publishes the matching execution-generation admissions.
    pub(crate) fn staged_activation_snapshot_exact(
        &self,
        receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    ) -> Option<CapTableProtectedEndpointActivationSnapshotV1> {
        if self.terminal
            || self.phase != CapTableUnpublishedBatchPhaseV1::Hidden
            || self.endpoint_set_digest.is_some()
            || !self.resident_exact()
            || receipt.participants() != self.identities()
            || receipt.target_projection_digests() != self.target_projection_digests()
            || receipt.endpoint_set_digest() == [0; 32]
        {
            return None;
        }
        let endpoint_set_digest = receipt.endpoint_set_digest();
        let expected = [self.producer_capabilities(), self.consumer_capabilities()];
        let snapshot = CapTableProtectedEndpointActivationSnapshotV1 {
            identities: self.identities(),
            slot_indices: self.targets.map(|target| target.slot_indices),
            publications: self.publication_identities(),
            namespaces: self
                .targets
                .map(|target| target.published_slots.map(|slot| slot.namespace)),
            domains: self
                .targets
                .map(|target| target.published_slots.map(|slot| slot.domain)),
            authorities: self.targets.map(|target| target.authorities),
            endpoint_set_digest,
        };
        (0..CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1)
            .all(|target_index| {
                snapshot
                    .revalidate_local_projection_exact(target_index, &expected[target_index])
                    .is_some()
            })
            .then_some(snapshot)
    }

    pub(crate) fn target_projection_digests(&self) -> [[u8; 32]; 2] {
        core::array::from_fn(|target_index| {
            let target = self.targets[target_index];
            let identity = target.identity;
            let mut hasher = Sha256::new();
            hasher.update(PROTECTED_ENDPOINT_TARGET_PROJECTION_DIGEST_DOMAIN_V1);
            hasher.update((target_index as u16).to_le_bytes());
            hasher.update(identity.full_pid().to_le_bytes());
            hasher.update(identity.root().to_le_bytes());
            hasher.update(identity.root_generation().to_le_bytes());
            hasher.update(identity.cap_table_owner_generation().to_le_bytes());
            for slot in target.published_slots {
                hasher.update(slot.cap.res_id.to_le_bytes());
                hasher.update(slot.cap.rights.to_le_bytes());
                hasher.update(slot.cap.mac.to_le_bytes());
                hasher.update(slot.namespace.raw().to_le_bytes());
                hasher.update(slot.domain.as_raw().to_le_bytes());
                hasher.update(slot.publication_epoch.to_le_bytes());
                hasher.update([u8::from(slot.valid)]);
            }
            hasher.finalize().into()
        })
    }

    pub(crate) fn resident_exact(&self) -> bool {
        let guard = CAP_TABLES.lock();
        self.targets.iter().all(|target| {
            target.identity.cap_table_owner_generation() == u64::from(target.owner_pid())
                && guard.tables.get(target.table_index).is_some_and(|table| {
                    table.owner_pid == target.owner_pid()
                        && matches!(table.phase, CAP_TABLE_RESERVED | CAP_TABLE_ACTIVE)
                        && target
                            .slot_indices
                            .iter()
                            .zip(target.published_slots.iter())
                            .all(|(index, published)| table.slots.get(*index) == Some(published))
                })
        })
    }

    pub(crate) fn bind_endpoint_set_receipt_exact(
        &self,
        receipt: crate::protected_endpoint::ProtectedEndpointSetReceiptV1,
    ) -> Option<CapTableEndpointSetReceiptBindingV1> {
        let participants = receipt.participants();
        let target_projection_digests = receipt.target_projection_digests();
        let endpoint_set_digest = receipt.endpoint_set_digest();
        (self.phase == CapTableUnpublishedBatchPhaseV1::Hidden
            && !self.terminal
            && self.resident_exact()
            && participants == self.identities()
            && target_projection_digests == self.target_projection_digests()
            && endpoint_set_digest != [0; 32])
            .then_some(CapTableEndpointSetReceiptBindingV1 {
                participants,
                target_projection_digests,
                endpoint_set_digest,
                _not_send_sync: PhantomData,
            })
    }

    pub(crate) fn mark_visible_retained(
        &mut self,
        binding: CapTableEndpointSetReceiptBindingV1,
    ) -> Result<(), CapTableError> {
        if self.phase != CapTableUnpublishedBatchPhaseV1::Hidden {
            return Err(CapTableError);
        }
        if binding.participants != self.identities()
            || binding.target_projection_digests != self.target_projection_digests()
            || binding.endpoint_set_digest == [0; 32]
        {
            return Err(CapTableError);
        }
        // The typed binding was minted only after the endpoint compositor
        // revalidated both exact current admissions and the complete receipt.
        // This post-CAS suffix advances move-only owner fields only.
        self.endpoint_set_digest = Some(binding.endpoint_set_digest);
        self.phase = CapTableUnpublishedBatchPhaseV1::VisibleRetained;
        Ok(())
    }

    fn rollback_hidden_in_place(&mut self) {
        if self.terminal || self.phase != CapTableUnpublishedBatchPhaseV1::Hidden {
            return;
        }
        let mut guard = CAP_TABLES.lock();
        let exact = self.targets.iter().all(|target| {
            guard.tables.get(target.table_index).is_some_and(|table| {
                table.owner_pid == target.owner_pid()
                    && matches!(table.phase, CAP_TABLE_RESERVED | CAP_TABLE_ACTIVE)
                    && (table.phase != CAP_TABLE_ACTIVE
                        || (table.cohort_root == target.identity.root()
                            && table.cohort_root_generation == target.identity.root_generation()))
                    && table.protected_endpoint_slot_count
                        >= PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 as u8
                    && target
                        .slot_indices
                        .iter()
                        .zip(target.published_slots.iter())
                        .all(|(index, published)| table.slots.get(*index) == Some(published))
            })
        });
        let hidden = self.targets.iter().all(|target| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(target.owner_pid())
                .is_none()
                && crate::proc::unpublished_generation::
                    published_execution_generation_admission_for_pid_root(
                        target.owner_pid(),
                        target.identity.root(),
                    )
                    .is_none()
        });
        if !exact || !hidden {
            cap_table_publication_fail_stop();
        }
        for target in self.targets.iter().rev() {
            let table = &mut guard.tables[target.table_index];
            for index in (0..PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1).rev() {
                table.slots[target.slot_indices[index]] = target.previous_slots[index];
            }
            table.protected_endpoint_slot_count -=
                PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 as u8;
        }
        self.terminal = true;
    }

    #[cfg(test)]
    pub(crate) fn rollback_hidden(mut self) {
        self.rollback_hidden_in_place();
    }
}

impl Drop for CapTableUnpublishedEndpointPairCustodyV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        match self.phase {
            CapTableUnpublishedBatchPhaseV1::Hidden => self.rollback_hidden_in_place(),
            CapTableUnpublishedBatchPhaseV1::VisibleRetained => {
                // Losing the only visible owner is not a cleanup request.
                self.terminal = true;
                cap_table_publication_fail_stop();
            }
        }
    }
}

/// Move-only correlation binding derived from the complete protected-endpoint
/// receipt. A caller-supplied digest alone cannot make exact-six CapSlots
/// visible or retire them.
#[must_use = "endpoint-set receipt binding must enter the exact CapTable custody"]
pub(crate) struct CapTableEndpointSetReceiptBindingV1 {
    participants: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    target_projection_digests: [[u8; 32]; 2],
    endpoint_set_digest: [u8; 32],
    _not_send_sync: PhantomData<*mut ()>,
}

/// Exact RES read pin coupled to one D-right Cap publication. Rollback always
/// runs while RES remains OWNER_LOCKED, then releases the read pin. This is the
/// only custody returned across lease creation/copyout.
#[must_use = "delegated capability publication must commit or roll back while RES is pinned"]
pub(crate) struct CapDelegationPublicationCustodyV1 {
    publication: Option<CapTablePublicationCustodyV1>,
    resource_pin: Option<
        crate::cap::res_table::ResOwnerReadPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    >,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapDelegationPublicationCustodyV1 {
    pub(crate) fn new(
        publication: CapTablePublicationCustodyV1,
        resource_pin: crate::cap::res_table::ResOwnerReadPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    ) -> Self {
        Self {
            publication: Some(publication),
            resource_pin: Some(resource_pin),
            _not_send_sync: PhantomData,
        }
    }

    pub(crate) fn identity(&self) -> CapTablePublicationIdentityV1 {
        self.publication
            .as_ref()
            .unwrap_or_else(|| cap_table_publication_fail_stop())
            .identity()
    }

    pub(crate) fn commit(mut self) -> Result<(), CapTableError> {
        let publication = self
            .publication
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        let result = publication.commit();
        self.resource_pin.take();
        result
    }
}

impl Drop for CapDelegationPublicationCustodyV1 {
    fn drop(&mut self) {
        // Field declaration order is not used as a contract: make the required
        // RES-pin -> CAP rollback -> RES unlock sequence explicit.
        self.publication.take();
        self.resource_pin.take();
    }
}

impl Drop for CapTablePublicationCustodyV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get_mut(self.table_index) else {
            return;
        };
        if table.owner_pid == self.owner_pid
            && table.phase == CAP_TABLE_ACTIVE
            && table.slots.get(self.slot_index) == Some(&self.published_slot)
        {
            table.slots[self.slot_index] = self.previous_slot;
        }
    }
}

#[must_use = "prepared capability rollback must commit or restore the publication"]
pub(crate) struct CapTablePublicationRollbackV1 {
    guard: MutexGuard<'static, CapTableSet>,
    table_index: usize,
    slot_index: usize,
    published_slot: CapSlot,
    previous_slot: CapSlot,
    committed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTablePublicationRollbackV1 {
    pub(crate) fn commit(mut self) {
        let table = &self.guard.tables[self.table_index];
        if table.slots[self.slot_index] != self.previous_slot {
            cap_table_publication_fail_stop();
        }
        self.committed = true;
    }
}

impl Drop for CapTablePublicationRollbackV1 {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let table = &mut self.guard.tables[self.table_index];
        if table.slots[self.slot_index] != self.previous_slot {
            cap_table_publication_fail_stop();
        }
        table.slots[self.slot_index] = self.published_slot;
    }
}

/// Exact CapSlot removal held under the global RES -> CAP lock order. The
/// caller may destroy resource-local policy state while this owner prevents
/// any concurrent Cap mutation. Drop restores the exact slot on failure.
#[must_use = "exact capability removal must commit with resource release or roll back"]
pub(crate) struct CapTableExactRemovalCustodyV1 {
    guard: MutexGuard<'static, CapTableSet>,
    table_index: usize,
    slot_index: usize,
    removed_slot: CapSlot,
    committed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTableExactRemovalCustodyV1 {
    pub(crate) fn commit(mut self) {
        if self.guard.tables[self.table_index].slots[self.slot_index] != CapSlot::vacant() {
            cap_table_publication_fail_stop();
        }
        self.committed = true;
    }
}

impl Drop for CapTableExactRemovalCustodyV1 {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let slot = &mut self.guard.tables[self.table_index].slots[self.slot_index];
        if *slot != CapSlot::vacant() {
            cap_table_publication_fail_stop();
        }
        *slot = self.removed_slot;
    }
}

#[cold]
#[track_caller]
fn cap_table_publication_fail_stop() -> ! {
    #[cfg(test)]
    panic!("capability publication custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::TablePublication,
        &[],
    );
}

/// Linear CapTable half of a T-right owner transfer.
///
/// Preparation validates the exact resident source token and destination
/// generation/capacity, reserves the destination, and takes the source while
/// retaining CAP_TABLES. Drop restores both exact slots unless the matching
/// RES generation transfer reaches its infallible commit suffix.
#[must_use = "prepared capability transfer must commit with its RES generation guard or roll back"]
pub(crate) struct CapTableTransferPublicationV1 {
    guard: MutexGuard<'static, CapTableSet>,
    source_table_index: usize,
    source_slot_index: usize,
    source_slot: CapSlot,
    destination_table_index: usize,
    destination_slot_index: usize,
    destination_slot: CapSlot,
    destination_previous_ram: Option<Vec<CapSlot>>,
    published_slot: CapSlot,
    resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    successor_pid: u32,
    committed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl CapTableTransferPublicationV1 {
    /// Publish the destination CapSlot while RES is still exact-generation
    /// locked, then perform the infallible RES owner change. CAP_TABLES remains
    /// held until both halves are complete, preserving the global
    /// RES_TABLE -> CAP_TABLES order used by group exit.
    pub(crate) fn commit_with_resource_transfer<'a, const N: usize>(
        mut self,
        resource_transfer: crate::cap::res_table::ResGenerationGuard<'a, N>,
    ) -> crate::cap::res_table::ResCommittedTransferGuard<'a, N> {
        if !resource_transfer.matches_authority_transfer_exact(
            ResId::new(self.published_slot.cap.res_id),
            self.resource_authority,
            self.successor_pid,
        ) {
            cap_table_transfer_fail_stop();
        }
        let source_current =
            self.guard.tables[self.source_table_index].slots[self.source_slot_index];
        if source_current.valid {
            cap_table_transfer_fail_stop();
        }
        if self.destination_table_index != self.source_table_index
            || self.destination_slot_index != self.source_slot_index
        {
            let destination_current =
                self.guard.tables[self.destination_table_index].slots[self.destination_slot_index];
            if destination_current.valid {
                cap_table_transfer_fail_stop();
            }
        }

        self.guard.tables[self.destination_table_index].slots[self.destination_slot_index] =
            self.published_slot;
        let committed_resource = resource_transfer.commit_transfer();
        self.committed = true;
        drop(self);
        committed_resource
    }
    pub(crate) fn commit_with_ram_backing_transfer<'a, const N: usize>(
        mut self,
        resource_transfer: crate::cap::res_table::ResRamBackingMutationV1<'_, 'a, N>,
    ) -> crate::cap::res_table::ResCommittedTransferGuard<'a, N> {
        if !resource_transfer.matches_transfer_exact(
            ResId::new(self.published_slot.cap.res_id),
            self.resource_authority,
            self.successor_pid,
        ) {
            cap_table_transfer_fail_stop();
        }
        let source_current =
            self.guard.tables[self.source_table_index].slots[self.source_slot_index];
        if source_current.valid {
            cap_table_transfer_fail_stop();
        }
        if self.destination_table_index != self.source_table_index
            || self.destination_slot_index != self.source_slot_index
        {
            let destination_current =
                self.guard.tables[self.destination_table_index].slots[self.destination_slot_index];
            if destination_current.valid {
                cap_table_transfer_fail_stop();
            }
        }

        self.guard.tables[self.destination_table_index].slots[self.destination_slot_index] =
            self.published_slot;
        let committed_resource = resource_transfer.commit_transfer();
        self.committed = true;
        drop(self);
        committed_resource
    }
}

impl Drop for CapTableTransferPublicationV1 {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let source_current =
            self.guard.tables[self.source_table_index].slots[self.source_slot_index];
        if source_current.valid {
            cap_table_transfer_fail_stop();
        }
        if self.destination_table_index != self.source_table_index
            || self.destination_slot_index != self.source_slot_index
        {
            let destination_current =
                self.guard.tables[self.destination_table_index].slots[self.destination_slot_index];
            if destination_current.valid {
                cap_table_transfer_fail_stop();
            }
            self.guard.tables[self.destination_table_index].slots[self.destination_slot_index] =
                self.destination_slot;
        }
        self.guard.tables[self.source_table_index].slots[self.source_slot_index] = self.source_slot;
        if let Some(previous) = self.destination_previous_ram.take() {
            self.guard.tables[self.destination_table_index]
                .slots
                .restore_ram_capacity(previous);
        }
    }
}

#[cold]
#[track_caller]
fn cap_table_transfer_fail_stop() -> ! {
    #[cfg(test)]
    panic!("capability transfer publication invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::TableTransfer,
        &[],
    );
}

/// Keeps an exact active capability generation stable while a bounded
/// resource operation copies its ABI record. Holding this guard prevents
/// generation terminal sealing from racing the operation.
pub(crate) struct CapTableResourceReadGuard {
    _guard: MutexGuard<'static, CapTableSet>,
}

/// Mutation-zero pin over one exact resident claim result.
///
/// The guard keeps the process generation and the selected `CapSlot` stable
/// across claim-receipt copyout. It owns no publication or removal method: an
/// `AlreadyOwnedByCaller` observation can only return the byte-identical token
/// that was already resident at acquisition time.
#[must_use = "exact resident claim observation must cover receipt copyout"]
pub(crate) struct CapTableExactClaimObservationV1 {
    _guard: MutexGuard<'static, CapTableSet>,
    capability: Capability,
}

impl CapTableExactClaimObservationV1 {
    pub(crate) const fn capability(&self) -> Capability {
        self.capability
    }
}

/// One resident capability operand required by a bounded kernel mutation.
///
/// `holder_pid` names the process whose live CapSlot actually supplied the
/// token. It is deliberately independent of the RES owner: delegated data
/// capabilities remain resident in the caller even when another service owns
/// the backing resource. Root capabilities may opt into an exact scope because
/// their authoritative publication is target-resident by ABI contract.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExactCapabilityMutationRequestV1 {
    holder_pid: u32,
    capability: Capability,
    required_rights: u32,
    expected_scope: Option<(NamespaceId, CapabilityDomain)>,
}

impl ExactCapabilityMutationRequestV1 {
    pub(crate) const fn resident(
        holder_pid: u32,
        capability: Capability,
        required_rights: u32,
    ) -> Self {
        Self {
            holder_pid,
            capability,
            required_rights,
            expected_scope: None,
        }
    }

    pub(crate) const fn scoped(
        holder_pid: u32,
        capability: Capability,
        required_rights: u32,
        namespace: NamespaceId,
        domain: CapabilityDomain,
    ) -> Self {
        Self {
            holder_pid,
            capability,
            required_rights,
            expected_scope: Some((namespace, domain)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ExactCapabilityMutationBindingV1 {
    request: ExactCapabilityMutationRequestV1,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ExactCapabilityMutationResourceV1 {
    resource: ResId,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
}

/// Build one canonical pin set without a quadratic scan per operand. Distinct
/// observations of the same resource may not collapse across incarnations.
fn canonicalize_mutation_resources(resources: &mut Vec<ExactCapabilityMutationResourceV1>) -> bool {
    resources.sort_unstable_by_key(|binding| binding.resource.0);
    if resources
        .windows(2)
        .any(|pair| pair[0].resource == pair[1].resource && pair[0].authority != pair[1].authority)
    {
        return false;
    }
    resources.dedup_by_key(|binding| binding.resource.0);
    true
}

/// Canonical, move-only custody for every capability operand of one mutation.
///
/// Acquisition order is fixed and source-guarded:
///
/// 1. snapshot and canonicalize unique resources by `ResId`;
/// 2. pin every exact RES authority/incarnation in that order;
/// 3. acquire one global CapTable guard and validate every actual holder slot;
/// 4. let the architecture acquire its lock-free address/root identity pin.
///
/// The dependency pins leave resource owners observable for mapping receipt
/// construction while excluding release, transfer, rotation, and group exit.
/// Field order releases CapTable before RES pins on every return.
#[must_use = "exact capability authority must cover the complete mutation"]
pub(crate) struct ExactCapabilityMutationAuthorityV1 {
    bindings: Vec<ExactCapabilityMutationBindingV1>,
    _capability_guard: CapTableResourceReadGuard,
    resource_pins: Vec<
        crate::cap::res_table::ResDependencyPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    >,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExactCaptureError {
    Invalid,
    Memory,
    SnapshotUnavailable,
    SnapshotLocked,
    Changed,
    Resident,
    Pin(crate::cap::res_table::ResTableError),
}

impl ExactCapabilityMutationAuthorityV1 {
    pub(crate) fn capture(requests: &[ExactCapabilityMutationRequestV1]) -> Option<Self> {
        Self::try_capture(requests).ok()
    }

    pub(crate) fn try_capture(
        requests: &[ExactCapabilityMutationRequestV1],
    ) -> Result<Self, ExactCaptureError> {
        if requests.is_empty() {
            return Err(ExactCaptureError::Invalid);
        }

        let mut bindings = Vec::new();
        bindings
            .try_reserve_exact(requests.len())
            .map_err(|_| ExactCaptureError::Memory)?;
        let mut resources = Vec::new();
        resources
            .try_reserve_exact(requests.len())
            .map_err(|_| ExactCaptureError::Memory)?;

        for request in requests.iter().copied() {
            if request.holder_pid == 0 {
                return Err(ExactCaptureError::Invalid);
            }
            let resource = ResId::new(request.capability.res_id);
            let authority = crate::RES_TABLE
                .mutation_snapshot_of(resource)
                .map_err(|error| match error {
                    crate::cap::res_table::ResTableError::Locked => {
                        ExactCaptureError::SnapshotLocked
                    }
                    _ => ExactCaptureError::SnapshotUnavailable,
                })?;
            if authority.meta.owner == 0
                || authority.meta.generation == 0
                || authority.incarnation == 0
                || request.capability.rights & request.required_rights != request.required_rights
                || !crate::cap::verify_with_authority(&request.capability, authority)
            {
                return Err(ExactCaptureError::Invalid);
            }
            bindings.push(ExactCapabilityMutationBindingV1 { request, authority });
            resources.push(ExactCapabilityMutationResourceV1 {
                resource,
                authority,
            });
        }

        // The mapping order is preserved in `bindings`; only pin acquisition is
        // canonical. This prevents intersecting batches from taking AB/BA RES
        // order while allowing one capability to map more than one page.
        if !canonicalize_mutation_resources(&mut resources) {
            return Err(ExactCaptureError::Invalid);
        }

        let mut resource_pins = Vec::new();
        resource_pins
            .try_reserve_exact(resources.len())
            .map_err(|_| ExactCaptureError::Memory)?;
        for binding in &resources {
            let pin = crate::RES_TABLE
                .pin_dependency_authority(binding.resource, binding.authority)
                .map_err(ExactCaptureError::Pin)?;
            if !pin.matches_authority_exact(binding.resource, binding.authority) {
                return Err(ExactCaptureError::Invalid);
            }
            resource_pins.push(pin);
        }

        let guard = CAP_TABLES.lock();
        if !bindings.iter().all(|binding| {
            guard.active_resource_authorized_exact_in_scope(
                binding.request.holder_pid,
                binding.request.capability,
                binding.authority,
                binding.request.required_rights,
                binding.request.expected_scope,
            )
        }) {
            return Err(ExactCaptureError::Resident);
        }
        let capability_guard = CapTableResourceReadGuard { _guard: guard };
        let authority = Self {
            bindings,
            _capability_guard: capability_guard,
            resource_pins,
        };
        authority
            .revalidate_all()
            .then_some(authority)
            .ok_or(ExactCaptureError::Changed)
    }

    /// Only the ordinary, fully pinned capture can admit a page transaction.
    /// A lock encountered before admission may also hide a bad token later
    /// in the batch. Classify the rejection only after unwinding all pins.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn capture_for_page_transaction(
        requests: &[ExactCapabilityMutationRequestV1],
    ) -> Result<Self, isize> {
        Self::try_capture(requests).map_err(|error| Self::page_transaction_errno(error, requests))
    }

    #[cfg(any(target_arch = "aarch64", test))]
    fn page_transaction_errno(
        error: ExactCaptureError,
        requests: &[ExactCapabilityMutationRequestV1],
    ) -> isize {
        use crate::cap::res_table::ResTableError;
        use abi::errno::{EBUSY, EPERM};

        if requests.is_empty()
            || !matches!(
                error,
                ExactCaptureError::SnapshotLocked | ExactCaptureError::Pin(ResTableError::Locked)
            )
        {
            return EPERM;
        }

        // Read-only authentication can observe a locked incarnation. It
        // never pins RES under CAP_TABLES, and cannot return authority.
        let guard = CAP_TABLES.lock();
        for request in requests {
            let resource = ResId::new(request.capability.res_id);
            let Some(authority) = crate::RES_TABLE.authentication_snapshot_of(resource) else {
                return EPERM;
            };
            if !guard.active_resource_authorized_exact_in_scope(
                request.holder_pid,
                request.capability,
                authority,
                request.required_rights,
                request.expected_scope,
            ) {
                return EPERM;
            }
        }
        EBUSY
    }

    pub(crate) fn authority_for(
        &self,
        capability: Capability,
    ) -> Option<crate::cap::res_table::ResAuthoritySnapshotV1> {
        self.bindings
            .iter()
            .find(|binding| binding.request.capability == capability)
            .map(|binding| binding.authority)
    }

    /// Borrow an already authenticated dependency. The caller cannot extract
    /// the CapTable guard or construct a resource owner from numeric labels.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn dependency_for(
        &self,
        capability: Capability,
    ) -> Option<
        &crate::cap::res_table::ResDependencyPinV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    > {
        let authority = self.authority_for(capability)?;
        self.resource_pins
            .iter()
            .find(|pin| pin.matches_authority_exact(ResId::new(capability.res_id), authority))
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn resource_owner_for(&self, capability: Capability) -> Option<u32> {
        self.authority_for(capability)
            .map(|authority| authority.meta.owner)
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn authority_for_resource(
        &self,
        resource: ResId,
    ) -> Option<crate::cap::res_table::ResAuthoritySnapshotV1> {
        self.bindings
            .iter()
            .find(|binding| binding.request.capability.res_id == resource.0)
            .map(|binding| binding.authority)
    }

    /// Mapping permissions derive from the authenticated resident operand,
    /// never from RES ownership or a caller's permission DTO. Ambiguous
    /// variants in a mixed-holder batch cannot supply a mapping ceiling.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn mapping_permissions_for_resource(&self, resource: ResId) -> Option<u32> {
        let mut matching = self
            .bindings
            .iter()
            .filter(|binding| binding.request.capability.res_id == resource.0);
        let first = matching.next()?;
        let rights = first.request.capability.rights;
        if matching.any(|binding| binding.request.capability.rights != rights) {
            return None;
        }
        self.revalidate_resource(resource).then_some(
            rights & (crate::cap::Rights::R | crate::cap::Rights::W | crate::cap::Rights::X).bits(),
        )
    }

    fn pinned_authority_is_current(
        &self,
        resource: ResId,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    ) -> bool {
        self.resource_pins
            .binary_search_by_key(&resource.0, |pin| pin.resource_identity().0)
            .ok()
            .is_some_and(|index| {
                self.resource_pins[index].matches_authority_exact(resource, authority)
            })
    }

    pub(crate) fn revalidate_capability(&self, capability: Capability) -> bool {
        let Some(authority) = self.authority_for(capability) else {
            return false;
        };
        crate::cap::verify_with_authority(&capability, authority)
            && self.pinned_authority_is_current(ResId::new(capability.res_id), authority)
    }

    /// Observe the process publication frontier before CAP_TABLES acquisition.
    /// The captured holder slots and page RES pins then exclude replacement
    /// through the publication suffix; do not repeat an ambient lookup under guard.
    pub(crate) fn capture_dma_inputs(
        pid: u32,
        requests: &[ExactCapabilityMutationRequestV1],
    ) -> Option<Self> {
        if !runtime_generation_is_published_exact(pid) {
            return None;
        }
        Self::capture(requests)
    }

    /// Consume the existing input guard into a hidden DMA output reservation.
    /// The caller retains the returned RES pins through the hardware suffix.
    /// No CAP_TABLES unlock/reacquisition occurs in this transition.
    pub(crate) fn reserve_dma_output(
        self,
        pid: u32,
        cap: Capability,
        namespace: NamespaceId,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        #[cfg(any(test, target_arch = "aarch64"))] binding: Option<
            &crate::iommu::authority::DmaBindingCustodyV2,
        >,
    ) -> Result<
        (
            CapTableHiddenPublicationReservationV1,
            Vec<
                crate::cap::res_table::ResDependencyPinV1<
                    'static,
                    { crate::cap::res_table::RES_TABLE_SIZE },
                >,
            >,
        ),
        CapTableError,
    > {
        let resource = ResId::new(cap.res_id);
        let rights = crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D
            | crate::cap::Rights::S;
        let inputs_authorized = self.inputs_owned_by(pid);
        #[cfg(any(test, target_arch = "aarch64"))]
        let inputs_authorized = inputs_authorized
            || binding.is_some_and(|binding| binding.authorizes_captured_inputs(pid, &self));
        if namespace.is_unbound()
            || resource.ty() != abi::capability::DMA_REGION_RESOURCE_TYPE_V1
            || !(cap.rights == rights.bits()
                || (cap.rights == crate::cap::Rights::S.bits()
                    && self.bindings.len() == 1
                    && self.bindings[0].request.capability.res_id >> 28
                        == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)))
            || !self
                ._capability_guard
                ._guard
                .tables
                .get(pid_index(pid))
                .is_some_and(|table| table.owner_pid == pid && table.phase == CAP_TABLE_ACTIVE)
            || !inputs_authorized
            || !self.revalidate_all()
        {
            return Err(CapTableError);
        }
        // The linear DMA claim supplies its not-yet-published authority;
        // an ambient lookup must not expose or replace that pending claim.
        if authority.meta.owner != pid || !crate::cap::verify_with_authority(&cap, authority) {
            return Err(CapTableError);
        }
        let Self {
            _capability_guard,
            resource_pins,
            ..
        } = self;
        let reservation = reserve_hidden_publication_with_guard(
            _capability_guard._guard,
            pid,
            cap,
            namespace,
            CapabilityDomain::PID,
            true,
        )?;
        Ok((reservation, resource_pins))
    }

    pub(crate) fn inputs_owned_by(&self, pid: u32) -> bool {
        !self.bindings.is_empty()
            && self.bindings.iter().all(|binding| {
                binding.request.holder_pid == pid && binding.authority.meta.owner == pid
            })
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn input_owned_by(&self, pid: u32, cap: Capability) -> bool {
        self.bindings.iter().any(|b| {
            b.request.holder_pid == pid
                && b.request.capability == cap
                && b.authority.meta.owner == pid
        }) && self.revalidate_capability(cap)
    }

    /// Called beneath the actual unprepared initial-image/Root custody. The
    /// existing CAP guard spans this vacant-slot publication and its output;
    /// source slots and general CLAIM/GRANT semantics are unchanged.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn publish_initial_image_readonly(
        &mut self,
        creator: u32,
        source: Capability,
        preview: abi::initial_image_readonly::Preview,
        target_root: Capability,
        namespace: NamespaceId,
    ) -> Result<u64, CapTableError> {
        if namespace.is_unbound()
            || !self.revalidate_all()
            || super::initial_image_readonly::preview(creator, source, self) != Some(preview)
        {
            return Err(CapTableError);
        }
        let resource = ResId::new(target_root.res_id);
        let target = resource.payload();
        if resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
            || target == creator
            || target == 0
            || target_root.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || !self.bindings.iter().any(|b| {
                b.request.holder_pid == target
                    && b.request.capability == target_root
                    && b.authority.meta.owner == target
            })
            || !self.revalidate_capability(target_root)
        {
            return Err(CapTableError);
        }
        let guard = &mut self._capability_guard._guard;
        let table = guard.table(target).ok_or(CapTableError)?;
        let preparation = table.slots.prepare(preview.capability.res_id, true)?;
        let index = preparation.index;
        let epoch = guard.allocate_publication_epoch()?;
        let table_index = pid_index(target);
        drop(preparation.install(&mut guard.tables[table_index].slots));
        guard.tables[table_index].slots[index] = CapSlot {
            cap: preview.capability,
            namespace,
            domain: CapabilityDomain::GENERIC,
            publication_epoch: epoch,
            valid: true,
        };
        Ok(epoch)
    }

    /// Input shape/owned RAM only. This cannot authorize a foreign Binding;
    /// the retained Runtime issuer must additionally supply its exact custody.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn dma_inputs_match_holder(
        &self,
        pid: u32,
        binding: Capability,
        namespace: NamespaceId,
    ) -> bool {
        let Some(first) = self.bindings.first() else {
            return false;
        };
        let rights = crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D;
        first.request
            == ExactCapabilityMutationRequestV1::scoped(
                pid,
                binding,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            )
            && abi::iommu_control::dma_binding_selector_v2_canonical(binding)
            && self.bindings[1..].iter().all(|b| {
                ResId::new(b.request.capability.res_id).ty() == 0
                    && b.request.holder_pid == pid
                    && b.authority.meta.owner == pid
                    && b.request.required_rights == rights.bits()
            })
            && self.revalidate_all()
    }

    /// Observe the actual holder under this already-retained CAP guard. The
    /// returned correlation identity never constitutes mutation authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn held_iommu_publication(
        &self,
        pid: u32,
        binding: Capability,
        namespace: NamespaceId,
    ) -> Option<CapTablePublicationIdentityV1> {
        if !self.dma_inputs_match_holder(pid, binding, namespace) {
            return None;
        }
        let table = self._capability_guard._guard.table(pid)?;
        let slot = table.slots.iter().find(|slot| {
            slot.valid
                && slot.cap == binding
                && slot.namespace == namespace
                && slot.domain == CapabilityDomain::PID
        })?;
        Some(CapTablePublicationIdentityV1 {
            owner_pid: pid,
            cap: binding,
            publication_epoch: slot.publication_epoch,
        })
    }

    pub(crate) fn revalidate_all(&self) -> bool {
        self.bindings.iter().all(|binding| {
            crate::cap::verify_with_authority(&binding.request.capability, binding.authority)
                && self.pinned_authority_is_current(
                    ResId::new(binding.request.capability.res_id),
                    binding.authority,
                )
        })
    }

    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn revalidate_resource(&self, resource: ResId) -> bool {
        let Some(authority) = self.authority_for_resource(resource) else {
            return false;
        };
        self.resource_pins
            .iter()
            .any(|pin| pin.matches_authority_exact(resource, authority))
            && self
                .bindings
                .iter()
                .filter(|binding| binding.request.capability.res_id == resource.0)
                .all(|binding| {
                    crate::cap::verify_with_authority(
                        &binding.request.capability,
                        binding.authority,
                    )
                })
    }
}

/// Acquire CAP_TABLES only after the caller has pinned the matching RES
/// authority. Besides rights, this validates the resident token MAC against
/// the exact RES incarnation so an old CapSlot cannot authorize a fresh ABA
/// incarnation with the same owner/generation metadata.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn acquire_exact_resource_read(
    pid: u32,
    cap: Capability,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    required_rights: u32,
) -> Option<CapTableResourceReadGuard> {
    if !runtime_generation_is_published_exact(pid) {
        return None;
    }
    let guard = CAP_TABLES.lock();
    if !guard.active_resource_authorized_exact(pid, cap, authority, required_rights) {
        return None;
    }
    Some(CapTableResourceReadGuard { _guard: guard })
}

/// Pin one exact, already-resident capability without allocating a slot or a
/// publication epoch. The requested rights and scope must match exactly;
/// weaker/stronger aliases and ambiguous resource publications fail closed.
/// The caller must already hold the matching exact RES authority pin, keeping
/// the global lock order `RES -> CAP_TABLES`.
pub(crate) fn pin_exact_claim_observation(
    pid: u32,
    res: ResId,
    requested_rights: u32,
    expected_namespace: NamespaceId,
    expected_domain: CapabilityDomain,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Option<CapTableExactClaimObservationV1> {
    if !runtime_generation_is_published_exact(pid)
        || authority.meta.owner != pid
        || authority.meta.generation == 0
        || authority.incarnation == 0
    {
        return None;
    }
    let guard = CAP_TABLES.lock();
    let table = guard.table(pid)?;
    let mut resident = table
        .slots
        .iter()
        .filter(|slot| slot.valid && slot.cap.res_id == res.0);
    let slot = *resident.next()?;
    if resident.next().is_some()
        || slot.publication_epoch == 0
        || slot.cap.rights != requested_rights
        || slot.namespace != expected_namespace
        || slot.domain != expected_domain
        || !crate::cap::verify_with_authority(&slot.cap, authority)
    {
        return None;
    }
    drop(resident);
    Some(CapTableExactClaimObservationV1 {
        _guard: guard,
        capability: slot.cap,
    })
}

#[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
pub(crate) fn claim_generation(pid: u32) -> bool {
    CAP_TABLES.lock().claim_generation(pid)
}

pub(crate) fn generation_claim_is_exact(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    CAP_TABLES
        .lock()
        .tables
        .get(pid_index(pid))
        .is_some_and(|table| {
            table.owner_pid == pid
                && table.phase == CAP_TABLE_RESERVED
                && table.cohort_pair_peer_pid == 0
                && table.cohort_pair_ordinal == CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
        })
}

fn pair_generation_claim_member_is_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    peer_pid: u32,
    ordinal: u8,
) -> bool {
    let pid = identity.full_pid();
    let ordinal = usize::from(ordinal);
    if identity.cap_table_owner_generation() != u64::from(pid)
        || pid == 0
        || peer_pid == 0
        || pid == peer_pid
        || ordinal >= CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1
        || pid_index(pid) == pid_index(peer_pid)
    {
        return false;
    }
    let guard = CAP_TABLES.lock();
    let Some(table) = guard.tables.get(pid_index(pid)) else {
        return false;
    };
    let Some(peer) = guard.tables.get(pid_index(peer_pid)) else {
        return false;
    };
    table.owner_pid == pid
        && table.phase == CAP_TABLE_RESERVED
        && table.cohort_root == 0
        && table.cohort_root_generation == 0
        && table.cohort_pair_peer_pid == peer_pid
        && table.cohort_pair_ordinal == ordinal as u8
        && peer.owner_pid == peer_pid
        && peer.phase == CAP_TABLE_RESERVED
        && peer.cohort_root == 0
        && peer.cohort_root_generation == 0
        && peer.cohort_pair_peer_pid == pid
        && peer.cohort_pair_ordinal == 1usize.wrapping_sub(ordinal) as u8
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn publish_generation(pid: u32) -> bool {
    CAP_TABLES.lock().publish_generation(pid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapTableCohortCustodyPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Bounded observation only. RAM publications are represented by their exact
/// vacancy predicate; no heap clone can enter the infallible cohort suffix.
#[derive(Clone, Copy)]
struct CapTableCohortObservationV1 {
    owner_pid: u32,
    phase: u8,
    #[cfg(test)]
    protected_endpoint_slot_count: u8,
    cohort_root: u64,
    cohort_root_generation: u64,
    cohort_pair_peer_pid: u32,
    cohort_pair_ordinal: u8,
    slots: [CapSlot; MAX_CAPS_PER_PROC],
    #[cfg(test)]
    ram_vacant: bool,
    ram_partition_valid: bool,
}

impl CapTableCohortObservationV1 {
    fn capture(table: &CapTable) -> Self {
        Self {
            owner_pid: table.owner_pid,
            phase: table.phase,
            #[cfg(test)]
            protected_endpoint_slot_count: table.protected_endpoint_slot_count,
            cohort_root: table.cohort_root,
            cohort_root_generation: table.cohort_root_generation,
            cohort_pair_peer_pid: table.cohort_pair_peer_pid,
            cohort_pair_ordinal: table.cohort_pair_ordinal,
            slots: table.slots.control,
            #[cfg(test)]
            ram_vacant: table.slots.ram_is_vacant(),
            ram_partition_valid: table.slots.ram_contains_only_ram(),
        }
    }
}

#[derive(Clone, Copy)]
struct CapTableCohortPairPreflightEntryV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    table_index: usize,
    table: CapTableCohortObservationV1,
}

fn cap_table_is_scalar_cohort_member_v1(table: &CapTable) -> bool {
    table.cohort_pair_peer_pid == 0
        && table.cohort_pair_ordinal == CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1
}

fn cap_table_cohort_pair_projection_v1(
    guard: &CapTableSet,
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
) -> Option<[CapTableCohortPairPreflightEntryV1; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1]> {
    let table_indices = [
        pid_index(identities[0].full_pid()),
        pid_index(identities[1].full_pid()),
    ];
    let tables = [
        CapTableCohortObservationV1::capture(guard.tables.get(table_indices[0])?),
        CapTableCohortObservationV1::capture(guard.tables.get(table_indices[1])?),
    ];
    if tables.iter().any(|table| !table.ram_partition_valid) {
        return None;
    }
    Some(core::array::from_fn(|index| {
        CapTableCohortPairPreflightEntryV1 {
            identity: identities[index],
            table_index: table_indices[index],
            table: tables[index],
        }
    }))
}

fn cap_table_cohort_pair_identity_layout_is_exact_v1(
    entries: &[CapTableCohortPairPreflightEntryV1; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
) -> bool {
    let identities = [entries[0].identity, entries[1].identity];
    identities[0].full_pid() != identities[1].full_pid()
        && entries[0].table_index != entries[1].table_index
        && identities[0].root() != identities[1].root()
        && identities.iter().enumerate().all(|(index, identity)| {
            abi::proc::exact_pid_identity_is_valid_v1(identity.full_pid())
                && entries[index].table_index == pid_index(identity.full_pid())
                && identity.root() != 0
                && identity.root_generation() != 0
                && identity.cap_table_owner_generation() == u64::from(identity.full_pid())
        })
}

fn cap_table_cohort_pair_preflight_is_exact_v1(
    entries: &[CapTableCohortPairPreflightEntryV1; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    expected_phase: u8,
) -> bool {
    cap_table_cohort_pair_identity_layout_is_exact_v1(entries)
        && entries.iter().enumerate().all(|(index, entry)| {
            let peer_index = 1usize.wrapping_sub(index);
            entry.table.owner_pid == entry.identity.full_pid()
                && entry.table.phase == expected_phase
                && entry.table.cohort_root == entry.identity.root()
                && entry.table.cohort_root_generation == entry.identity.root_generation()
                && entry.table.cohort_pair_peer_pid == entries[peer_index].identity.full_pid()
                && entry.table.cohort_pair_ordinal == index as u8
        })
}

fn cap_table_cohort_pair_preflight_then_apply_exact_v1(
    entries: &[CapTableCohortPairPreflightEntryV1; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    expected_phase: u8,
    ordinals: [usize; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    mut apply: impl FnMut(usize),
) -> bool {
    if !cap_table_cohort_pair_preflight_is_exact_v1(entries, expected_phase)
        || (ordinals != CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1
            && ordinals != CAP_TABLE_COHORT_PAIR_REVERSE_ORDINALS_V1)
    {
        return false;
    }
    for ordinal in ordinals {
        apply(ordinal);
    }
    true
}

/// Sole move-only owner for a cohort-bound CapTable generation.
///
/// The ACTIVE phase is installed before the selector CAS so capability
/// materialization can finish while hidden.  External CapTable APIs still
/// require the exact current selector record, and the post-CAS transition
/// changes only this owner's Rust state.
#[must_use = "cohort CapTable custody must be retained, rolled back, or retired"]
pub(crate) struct CapTableCohortGenerationCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: CapTableCohortCustodyPhaseV1,
    armed: bool,
    _not_sync: PhantomData<core::cell::Cell<()>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Reversible transfer of this PID's payload and exact cohort tags. The writer
/// remains held after the owner-local post-CAS move until this wrapper drops.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "resolve the old owner and retain the writer through new resident install"]
pub(crate) struct PreparedCapTableImageReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<CapTableCohortGenerationCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    writer: Option<crate::sync::MutexGuard<'static, CapTableSet>>,
    materialized: bool,
    committed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedCapTableImageReplacementV1 {
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    fn writer_retains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let (root_tag, generation_tag) = self.tags.at(identity);
        self.writer
            .as_ref()
            .and_then(|writer| writer.tables.get(pid_index(identity.full_pid())))
            .is_some_and(|table| {
                table.owner_pid == identity.full_pid()
                    && table.phase == CAP_TABLE_ACTIVE
                    && cap_table_is_scalar_cohort_member_v1(table)
                    && table.cohort_root == root_tag
                    && table.cohort_root_generation == generation_tag
            })
    }

    fn set_root_tuple_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let table = self
            .writer
            .as_mut()
            .and_then(|writer| writer.tables.get_mut(pid_index(identity.full_pid())))
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        table.cohort_root_generation = generation_tag;
        table.cohort_root = root_tag;
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| cap_table_publication_fail_stop())
            .identity;
        if self.committed || self.materialized || !self.writer_retains_exact(old) {
            cap_table_publication_fail_stop();
        }
        self.set_root_tuple_infallible(self.successor);
        self.materialized = true;
    }

    /// Only local ownership moves here: no atomics, allocation, admission or
    /// global revalidation follows the common selector CAS.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> CapTableCohortGenerationCustodyV1 {
        if self.committed || !self.materialized {
            cap_table_publication_fail_stop();
        }
        let mut owner = self
            .old
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        owner.identity = self.successor;
        owner.phase = CapTableCohortCustodyPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(mut self) -> CapTableCohortGenerationCustodyV1 {
        self.rollback_owner_before_selector()
    }

    /// Return old custody while retaining this exact writer until the old
    /// resident and all rollback resources are installed. Drop releases it.
    pub(crate) fn rollback_owner_before_selector(&mut self) -> CapTableCohortGenerationCustodyV1 {
        if self.committed {
            cap_table_publication_fail_stop();
        }
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| cap_table_publication_fail_stop())
            .identity;
        let observed = if self.materialized {
            self.successor
        } else {
            old
        };
        if !self.writer_retains_exact(observed) {
            cap_table_publication_fail_stop();
        }
        if self.materialized {
            self.set_root_tuple_infallible(old);
        }
        let owner = self
            .old
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop());
        self.committed = true;
        self.successor = old;
        self.materialized = false;
        owner
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedCapTableImageReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            // Never discard a live old owner or reopen a partially moved PID.
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            cap_table_publication_fail_stop();
        }
        if self.writer.is_some() && !self.writer_retains_exact(self.successor) {
            cap_table_publication_fail_stop();
        }
        drop(self.writer.take());
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CapTableImagePrepareError {
    WriterContended,
    IdentityMismatch,
}

impl CapTableCohortGenerationCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: CapTableCohortCustodyPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The binding is comparison evidence; this actual old owner and its
    /// domain writer supply mutation custody. No scalar tuple grants it.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
    ) -> Result<PreparedCapTableImageReplacementV1, (Self, CapTableImagePrepareError)> {
        let identities = (binding.is_shared()
            == (self.phase == CapTableCohortCustodyPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err((self, CapTableImagePrepareError::IdentityMismatch));
        };
        let prepared = self.prepare_image_replacement_bound(old, successor)?;
        if binding.identities_exact() != Some((old, successor)) {
            return Err((
                prepared.rollback_before_selector(),
                CapTableImagePrepareError::IdentityMismatch,
            ));
        }
        Ok(prepared)
    }

    // The same production backend is tested without minting a selector binding.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<PreparedCapTableImageReplacementV1, (Self, CapTableImagePrepareError)> {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == CapTableCohortCustodyPhaseV1::SharedMember,
        );

        if !self.armed
            || !matches!(
                self.phase,
                CapTableCohortCustodyPhaseV1::VisibleRetained
                    | CapTableCohortCustodyPhaseV1::SharedMember
            )
            || self.identity != old
            || old.full_pid() != successor.full_pid()
            || old.root() == successor.root()
            || old.cap_table_owner_generation() != successor.cap_table_owner_generation()
        {
            return Err((self, CapTableImagePrepareError::IdentityMismatch));
        }

        let Some(writer) = CAP_TABLES.try_lock() else {
            return Err((self, CapTableImagePrepareError::WriterContended));
        };
        let prepared = PreparedCapTableImageReplacementV1 {
            tags,
            old: Some(self),
            successor,
            writer: Some(writer),
            materialized: false,
            committed: false,
        };
        if !prepared.writer_retains_exact(old) {
            let mut prepared = prepared;
            prepared.committed = true;
            let old = prepared.old.take().unwrap();
            drop(prepared.writer.take());
            return Err((old, CapTableImagePrepareError::IdentityMismatch));
        }
        Ok(prepared)
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86_64 Phase 5 validates this exact CapTable identity directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    #[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        let guard = CAP_TABLES.lock();
        guard
            .tables
            .get(pid_index(self.identity.full_pid()))
            .is_some_and(|table| {
                self.armed
                    && table.owner_pid == self.identity.full_pid()
                    && table.phase == CAP_TABLE_ACTIVE
                    && table.cohort_root == self.identity.root()
                    && table.cohort_root_generation == self.identity.root_generation()
                    && cap_table_is_scalar_cohort_member_v1(table)
            })
    }

    #[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
    /// Performs the last CapTable phase write before the selector CAS.
    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        let mut guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get_mut(pid_index(self.identity.full_pid())) else {
            core::mem::forget(guard);
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        };
        if !self.armed
            || self.phase != CapTableCohortCustodyPhaseV1::Claimed
            || table.owner_pid != self.identity.full_pid()
            || table.phase != CAP_TABLE_RESERVED
            || table.cohort_root != self.identity.root()
            || table.cohort_root_generation != self.identity.root_generation()
            || !cap_table_is_scalar_cohort_member_v1(table)
        {
            core::mem::forget(guard);
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
        table.phase = CAP_TABLE_ACTIVE;
        drop(guard);
        self.phase = CapTableCohortCustodyPhaseV1::HiddenResident;
        self
    }

    #[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
    /// Post-selector-CAS ownership transition only; no table field is written.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if self.phase != CapTableCohortCustodyPhaseV1::HiddenResident
            || !self.revalidate_hidden_or_visible_exact()
            || !runtime_generation_is_published_exact(self.identity.full_pid())
        {
            cap_table_publication_fail_stop();
        }
        self.phase = CapTableCohortCustodyPhaseV1::VisibleRetained;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let guard = CAP_TABLES.lock();
        let terminal = guard
            .tables
            .get(pid_index(self.identity.full_pid()))
            .is_some_and(|table| {
                table.owner_pid == 0
                    && table.phase == CAP_TABLE_FREE
                    && table.cohort_root == 0
                    && table.cohort_root_generation == 0
                    && cap_table_is_scalar_cohort_member_v1(table)
            });
        drop(guard);
        if !self.armed || self.phase != CapTableCohortCustodyPhaseV1::VisibleRetained || !terminal {
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == CapTableCohortCustodyPhaseV1::SharedMember {
            return;
        }
        if self.phase == CapTableCohortCustodyPhaseV1::VisibleRetained
            || runtime_generation_is_published_exact(self.identity.full_pid())
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_some()
        {
            self.armed = false;
            cap_table_publication_fail_stop();
        }
        let mut guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get_mut(pid_index(self.identity.full_pid())) else {
            self.armed = false;
            cap_table_publication_fail_stop();
        };
        let expected_phase = match self.phase {
            CapTableCohortCustodyPhaseV1::Claimed => CAP_TABLE_RESERVED,
            CapTableCohortCustodyPhaseV1::HiddenResident => CAP_TABLE_ACTIVE,
            CapTableCohortCustodyPhaseV1::VisibleRetained
            | CapTableCohortCustodyPhaseV1::SharedMember => unreachable!(),
        };
        if table.owner_pid != self.identity.full_pid()
            || table.phase != expected_phase
            || table.cohort_root != self.identity.root()
            || table.cohort_root_generation != self.identity.root_generation()
            || !cap_table_is_scalar_cohort_member_v1(table)
        {
            self.armed = false;
            cap_table_publication_fail_stop();
        }
        table.clear();
        table.owner_pid = 0;
        table.phase = CAP_TABLE_FREE;
        self.armed = false;
    }
}

impl Drop for CapTableCohortGenerationCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

/// Non-decomposable owner for two CapTable cohort-generation custodies.
///
/// The exact identity array is evidence, not separable custody: this single
/// authority owns both pair markers and every lifecycle transition acquires
/// `CAP_TABLES` once, validates both participants before the first mutation,
/// and applies either ordinal `[0, 1]` or rollback ordinal `[1, 0]`.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes atomic pair custody before the production lifecycle compositor is connected"
    )
)]
#[must_use = "paired CapTable cohort custody must remain owned as one unit"]
pub(crate) struct CapTableCohortGenerationPairCustodyV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1],
    phase: CapTableCohortCustodyPhaseV1,
    armed: bool,
    _not_sync: PhantomData<core::cell::Cell<()>>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes atomic pair custody before the production lifecycle compositor is connected"
    )
)]
impl CapTableCohortGenerationPairCustodyV1 {
    pub(crate) const fn identity_pair(
        &self,
    ) -> [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1] {
        self.identities
    }

    pub(crate) fn hidden_resident_exact(&self) -> bool {
        self.armed
            && self.phase == CapTableCohortCustodyPhaseV1::HiddenResident
            && self.exact_frontier_is_still_hidden_v1()
            && self.revalidate_hidden_or_visible_exact()
    }

    /// Revalidate the same hidden pair immediately after the common selector
    /// publishes both exact admissions. This is observation only: neither
    /// CapTable nor selector state is changed, and the move-only pair custody
    /// remains in `HiddenResident` until the caller advances it below.
    pub(crate) fn selector_published_hidden_resident_exact(&self) -> bool {
        let admissions_are_exact = self.identities.iter().all(|identity| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    identity.full_pid(),
                    identity.root(),
                )
                .is_some_and(|admission| admission.identity() == *identity)
                && runtime_generation_is_published_exact(identity.full_pid())
        });
        self.armed
            && self.phase == CapTableCohortCustodyPhaseV1::HiddenResident
            && admissions_are_exact
            && self.revalidate_hidden_or_visible_exact()
    }

    pub(crate) fn visible_retained_exact(&self) -> bool {
        self.armed
            && self.phase == CapTableCohortCustodyPhaseV1::VisibleRetained
            && self.revalidate_hidden_or_visible_exact()
    }

    fn exact_frontier_is_still_hidden_v1(&self) -> bool {
        self.identities.iter().all(|identity| {
            !runtime_generation_is_published_exact(identity.full_pid())
                && crate::proc::unpublished_generation::
                    published_execution_generation_admission_for_pid_root(
                        identity.full_pid(),
                        identity.root(),
                    )
                    .is_none()
        })
    }

    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        if !self.armed
            || !matches!(
                self.phase,
                CapTableCohortCustodyPhaseV1::HiddenResident
                    | CapTableCohortCustodyPhaseV1::VisibleRetained
            )
        {
            return false;
        }
        let guard = CAP_TABLES.lock();
        cap_table_cohort_pair_projection_v1(&guard, self.identities).is_some_and(|entries| {
            cap_table_cohort_pair_preflight_is_exact_v1(&entries, CAP_TABLE_ACTIVE)
        })
    }

    /// Performs both final local phase writes before the selector CAS.
    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        if !self.armed
            || self.phase != CapTableCohortCustodyPhaseV1::Claimed
            || !self.exact_frontier_is_still_hidden_v1()
        {
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
        let mut guard = CAP_TABLES.lock();
        let Some(entries) = cap_table_cohort_pair_projection_v1(&guard, self.identities) else {
            core::mem::forget(guard);
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        };
        if !cap_table_cohort_pair_preflight_then_apply_exact_v1(
            &entries,
            CAP_TABLE_RESERVED,
            CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1,
            |index| {
                guard.tables[entries[index].table_index].phase = CAP_TABLE_ACTIVE;
            },
        ) {
            core::mem::forget(guard);
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
        drop(guard);
        self.phase = CapTableCohortCustodyPhaseV1::HiddenResident;
        self
    }

    /// Known selector-CAS loss remains wholly pre-frontier and is therefore
    /// reversible. Both exact tables are cleared under one guard, ordinal 1
    /// before ordinal 0.
    pub(crate) fn rollback_before_selector_cas_infallible(mut self) {
        self.rollback_hidden_or_claimed_in_place();
        if self.armed {
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
    }

    /// Post-selector-CAS transition retains the one pair authority. It does
    /// not write either CapTable and cannot return individual member owners.
    pub(crate) fn enter_visible_retained_ownership_infallible(mut self) -> Self {
        let admissions_are_exact = self.identities.iter().all(|identity| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    identity.full_pid(),
                    identity.root(),
                )
                .is_some_and(|admission| admission.identity() == *identity)
                && runtime_generation_is_published_exact(identity.full_pid())
        });
        let guard = CAP_TABLES.lock();
        let exact_tables = cap_table_cohort_pair_projection_v1(&guard, self.identities)
            .is_some_and(|entries| {
                cap_table_cohort_pair_preflight_is_exact_v1(&entries, CAP_TABLE_ACTIVE)
            });
        if !self.armed
            || self.phase != CapTableCohortCustodyPhaseV1::HiddenResident
            || !admissions_are_exact
            || !exact_tables
        {
            core::mem::forget(guard);
            core::mem::forget(self);
            cap_table_publication_fail_stop();
        }
        drop(guard);
        self.phase = CapTableCohortCustodyPhaseV1::VisibleRetained;
        self
    }

    fn rollback_hidden_or_claimed_in_place(&mut self) {
        if !self.armed {
            return;
        }
        if self.phase == CapTableCohortCustodyPhaseV1::VisibleRetained
            || !self.exact_frontier_is_still_hidden_v1()
        {
            self.armed = false;
            cap_table_publication_fail_stop();
        }
        let expected_phase = match self.phase {
            CapTableCohortCustodyPhaseV1::Claimed => CAP_TABLE_RESERVED,
            CapTableCohortCustodyPhaseV1::HiddenResident => CAP_TABLE_ACTIVE,
            CapTableCohortCustodyPhaseV1::VisibleRetained
            | CapTableCohortCustodyPhaseV1::SharedMember => unreachable!(),
        };
        let mut guard = CAP_TABLES.lock();
        let Some(entries) = cap_table_cohort_pair_projection_v1(&guard, self.identities) else {
            self.armed = false;
            core::mem::forget(guard);
            cap_table_publication_fail_stop();
        };
        if !cap_table_cohort_pair_preflight_then_apply_exact_v1(
            &entries,
            expected_phase,
            CAP_TABLE_COHORT_PAIR_REVERSE_ORDINALS_V1,
            |index| {
                let table = &mut guard.tables[entries[index].table_index];
                table.clear();
                table.owner_pid = 0;
                table.phase = CAP_TABLE_FREE;
            },
        ) {
            self.armed = false;
            core::mem::forget(guard);
            cap_table_publication_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for CapTableCohortGenerationPairCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_or_claimed_in_place();
    }
}

#[cfg(any(test, target_arch = "x86_64", kagiroi_linux_personality_active))]
pub(crate) fn bind_cohort_generation_claim_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<CapTableCohortGenerationCustodyV1> {
    let mut guard = CAP_TABLES.lock();
    let table = guard.tables.get_mut(pid_index(identity.full_pid()))?;
    if table.owner_pid != identity.full_pid()
        || table.phase != CAP_TABLE_RESERVED
        || table.cohort_root != 0
        || table.cohort_root_generation != 0
        || !cap_table_is_scalar_cohort_member_v1(table)
    {
        return None;
    }
    table.cohort_root_generation = identity.root_generation();
    table.cohort_root = identity.root();
    drop(guard);
    Some(CapTableCohortGenerationCustodyV1 {
        identity,
        phase: CapTableCohortCustodyPhaseV1::Claimed,
        armed: true,
        _not_sync: PhantomData,
    })
}

/// Atomically transfer two exact move-only CapTable claims into one
/// non-decomposable cohort custody.
///
/// Every owner, PID-slot, identity, and resident-table check completes under
/// one guard before either table is mutated. Rejection therefore returns both
/// still-armed claim owners with both resident tables unchanged.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 establishes atomic pair custody before the production lifecycle compositor is connected"
    )
)]
pub(crate) fn bind_cohort_generation_claim_owner_pair_exact(
    mut owner: CapTableUnpublishedGenerationClaimPairOwnerV1,
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
) -> Result<CapTableCohortGenerationPairCustodyV1, CapTableUnpublishedGenerationClaimPairOwnerV1> {
    let mut guard = CAP_TABLES.lock();
    let owner_pids = owner.identities.map(|identity| identity.full_pid());
    let table_indices = [pid_index(owner_pids[0]), pid_index(owner_pids[1])];
    let roots_are_distinct = identities[0].root() != identities[1].root();
    let identities_are_exact = (0..2).all(|index| {
        owner.armed
            && owner.identities[index] == identities[index]
            && abi::proc::exact_pid_identity_is_valid_v1(owner_pids[index])
            && identities[index].full_pid() == owner_pids[index]
            && identities[index].cap_table_owner_generation() == u64::from(owner_pids[index])
    });
    let tables_are_exact = (0..2).all(|index| {
        guard.tables.get(table_indices[index]).is_some_and(|table| {
            table.owner_pid == owner_pids[index]
                && table.phase == CAP_TABLE_RESERVED
                && table.cohort_root == 0
                && table.cohort_root_generation == 0
                && table.cohort_pair_peer_pid == owner_pids[1usize.wrapping_sub(index)]
                && table.cohort_pair_ordinal == index as u8
        })
    });
    if owner_pids[0] == owner_pids[1]
        || table_indices[0] == table_indices[1]
        || !roots_are_distinct
        || !identities_are_exact
        || !tables_are_exact
    {
        drop(guard);
        return Err(owner);
    }

    for index in 0..2 {
        let table = &mut guard.tables[table_indices[index]];
        table.cohort_root_generation = identities[index].root_generation();
        table.cohort_root = identities[index].root();
    }
    drop(guard);
    owner.armed = false;
    Ok(CapTableCohortGenerationPairCustodyV1 {
        identities,
        phase: CapTableCohortCustodyPhaseV1::Claimed,
        armed: true,
        _not_sync: PhantomData,
    })
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86 claims CapTable last and therefore has no post-claim rollback edge"
    )
)]
pub(crate) fn rollback_generation_claim(pid: u32) -> bool {
    CAP_TABLES.lock().rollback_generation_claim(pid)
}

#[must_use = "capability table terminal seal must be aborted or committed"]
pub struct CapTableGenerationTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    armed: bool,
}

impl<const CAPACITY: usize> CapTableGenerationTerminalSealV1<CAPACITY> {
    fn abort_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = CAP_TABLES.lock();
        for pid in self.members.as_slice().iter().rev().copied() {
            let table = &mut guard.tables[pid_index(pid)];
            if table.owner_pid != pid || table.phase != CAP_TABLE_SEALED {
                cap_table_terminal_fail_stop();
            }
            table.phase = CAP_TABLE_ACTIVE;
        }
        self.armed = false;
    }

    pub fn arm_terminal_commit(mut self) -> CapTableGenerationTerminalArmedV1<CAPACITY> {
        let guard = CAP_TABLES.lock();
        for pid in self.members.as_slice().iter().copied() {
            let table = &guard.tables[pid_index(pid)];
            if table.owner_pid != pid || table.phase != CAP_TABLE_SEALED {
                cap_table_terminal_fail_stop();
            }
        }
        self.armed = false;
        CapTableGenerationTerminalArmedV1 {
            guard: Some(guard),
            members: self.members,
            armed: true,
        }
    }
}

impl<const CAPACITY: usize> Drop for CapTableGenerationTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

#[must_use = "armed cap-table terminal owner must be aborted or committed"]
pub struct CapTableGenerationTerminalArmedV1<const CAPACITY: usize> {
    guard: Option<MutexGuard<'static, CapTableSet>>,
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    armed: bool,
}

impl<const CAPACITY: usize> CapTableGenerationTerminalArmedV1<CAPACITY> {
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn contains_resource(&self, pid: u32, res: ResId) -> bool {
        self.armed
            && self.members.as_slice().binary_search(&pid).is_ok()
            && self
                .guard
                .as_ref()
                .is_some_and(|guard| guard.sealed_resource_present(pid, res.0))
    }

    fn abort_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let guard = self
            .guard
            .as_mut()
            .unwrap_or_else(|| cap_table_terminal_fail_stop());
        for pid in self.members.as_slice().iter().rev().copied() {
            let table = &mut guard.tables[pid_index(pid)];
            if table.owner_pid != pid || table.phase != CAP_TABLE_SEALED {
                cap_table_terminal_fail_stop();
            }
            table.phase = CAP_TABLE_ACTIVE;
        }
        self.armed = false;
    }

    pub fn abort(mut self) {
        self.abort_in_place();
    }

    /// Complete an exact-generation teardown while the caller is still on a
    /// reversible, returning executor. Unlike `commit_infallible`, this path
    /// deliberately does not create replacement-executor custody: the table
    /// guard is released before the caller can cross a no-return frontier.
    pub fn commit_for_reversible_release(mut self) {
        let guard = self
            .guard
            .as_mut()
            .unwrap_or_else(|| cap_table_terminal_fail_stop());
        for pid in self.members.as_slice().iter().copied() {
            let table = &mut guard.tables[pid_index(pid)];
            if table.owner_pid != pid || table.phase != CAP_TABLE_SEALED {
                cap_table_terminal_fail_stop();
            }
            table.clear_publications_for_terminal_commit();
        }
        self.armed = false;
        self.guard.take();
    }
}

impl<const CAPACITY: usize> Drop for CapTableGenerationTerminalArmedV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

fn terminal_member_set_preserves_exact_cohort_pairs_v1<const CAPACITY: usize>(
    guard: &CapTableSet,
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> bool {
    members.as_slice().iter().copied().all(|pid| {
        let Some(table) = guard.tables.get(pid_index(pid)) else {
            return false;
        };
        if pid == 0 || table.owner_pid != pid || table.phase != CAP_TABLE_ACTIVE {
            return false;
        }
        if cap_table_is_scalar_cohort_member_v1(table) {
            return true;
        }
        if table.cohort_pair_peer_pid == 0
            || usize::from(table.cohort_pair_ordinal) >= CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1
            || table.cohort_pair_peer_pid == pid
            || members
                .as_slice()
                .binary_search(&table.cohort_pair_peer_pid)
                .is_err()
            || table.cohort_root == 0
            || table.cohort_root_generation == 0
        {
            return false;
        }
        let Some(peer) = guard.tables.get(pid_index(table.cohort_pair_peer_pid)) else {
            return false;
        };
        peer.owner_pid == table.cohort_pair_peer_pid
            && peer.phase == CAP_TABLE_ACTIVE
            && peer.cohort_root != 0
            && peer.cohort_root_generation != 0
            && peer.cohort_root != table.cohort_root
            && peer.cohort_pair_peer_pid == pid
            && usize::from(peer.cohort_pair_ordinal)
                == 1usize.wrapping_sub(usize::from(table.cohort_pair_ordinal))
    })
}

pub fn prepare_generation_terminal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<CapTableGenerationTerminalSealV1<CAPACITY>, CapTableError> {
    if members
        .as_slice()
        .iter()
        .copied()
        .any(|pid| !runtime_generation_is_published_exact(pid))
    {
        return Err(CapTableError);
    }
    let mut guard = CAP_TABLES.lock();
    if !terminal_member_set_preserves_exact_cohort_pairs_v1(&guard, &members) {
        return Err(CapTableError);
    }
    if members.as_slice().iter().copied().any(|pid| {
        guard.tables.get(pid_index(pid)).is_some_and(|table| {
            table.slots.iter().any(|slot| {
                slot.valid && generic_cap_table_mutation_denied_v1(ResId::new(slot.cap.res_id))
            })
        })
    }) {
        return Err(CapTableError);
    }
    let mut sealed = 0;
    while sealed < members.len() {
        let pid = members.as_slice()[sealed];
        let Some(table) = guard.tables.get_mut(pid_index(pid)) else {
            rollback_terminal_prefix(&mut guard, members.as_slice(), sealed);
            return Err(CapTableError);
        };
        if pid == 0 || table.owner_pid != pid || table.phase != CAP_TABLE_ACTIVE {
            rollback_terminal_prefix(&mut guard, members.as_slice(), sealed);
            return Err(CapTableError);
        }
        table.phase = CAP_TABLE_SEALED;
        sealed += 1;
    }
    Ok(CapTableGenerationTerminalSealV1 {
        members,
        armed: true,
    })
}

fn rollback_terminal_prefix(guard: &mut CapTableSet, members: &[u32], sealed: usize) {
    let mut cursor = sealed;
    while cursor != 0 {
        cursor -= 1;
        let pid = members[cursor];
        let table = &mut guard.tables[pid_index(pid)];
        if table.owner_pid != pid || table.phase != CAP_TABLE_SEALED {
            cap_table_terminal_fail_stop();
        }
        table.phase = CAP_TABLE_ACTIVE;
    }
}

#[cold]
#[track_caller]
fn cap_table_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("capability table terminal invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::TableTerminal,
        &[],
    );
}

#[inline]
fn publication_frontier_is_current_exact_with(
    pid: u32,
    cohort_root: u64,
    cohort_root_generation: u64,
    cohort_is_current_exact: impl FnOnce(u32, u64, u64) -> bool,
    legacy_is_published: impl FnOnce(u32) -> bool,
) -> bool {
    if cohort_root != 0 || cohort_root_generation != 0 {
        return cohort_root != 0
            && cohort_root_generation != 0
            && cohort_is_current_exact(pid, cohort_root, cohort_root_generation);
    }
    legacy_is_published(pid)
}

#[inline]
fn runtime_generation_is_published_exact(pid: u32) -> bool {
    let (cohort_root, cohort_root_generation) = {
        let guard = CAP_TABLES.lock();
        let Some(table) = guard.tables.get(pid_index(pid)) else {
            return false;
        };
        if pid == 0 || table.owner_pid != pid {
            return false;
        }
        (table.cohort_root, table.cohort_root_generation)
    };
    publication_frontier_is_current_exact_with(
        pid,
        cohort_root,
        cohort_root_generation,
        |full_pid, root, root_generation| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(full_pid)
                .is_some_and(|admission| {
                    let identity = admission.identity();
                    identity.full_pid() == full_pid
                        && identity.root() == root
                        && identity.root_generation() == root_generation
                        && identity.cap_table_owner_generation() == u64::from(full_pid)
                })
        },
        legacy_runtime_generation_is_published_exact,
    )
}

#[inline]
fn legacy_runtime_generation_is_published_exact(pid: u32) -> bool {
    #[cfg(test)]
    {
        crate::sched::config::generation_is_published_exact(pid)
    }
    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        crate::sched::arch::pid_state_generation_is_published_exact(pid)
    }
    #[cfg(all(not(test), not(target_arch = "aarch64")))]
    {
        crate::sched::config::generation_is_published_exact(pid)
    }
}

#[inline]
fn generic_cap_table_mutation_denied_v1(res: ResId) -> bool {
    abi::capability::typed_resource_generic_operation_denied_v2(res.ty())
}

#[inline]
fn generic_cap_table_observation_denied_v1(res: ResId) -> bool {
    abi::capability::claim_scope_class_v1(res.ty())
        == abi::capability::ClaimScopeClassV1::NotObservable
}

pub fn insert(
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
) -> Result<(), CapTableError> {
    if !runtime_generation_is_published_exact(pid)
        || generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
    {
        return Err(CapTableError);
    }
    CAP_TABLES.lock().insert(pid, cap, namespace, domain)
}

fn prepare_publication_with_guard(
    mut guard: MutexGuard<'static, CapTableSet>,
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<CapTablePublicationCustodyV1, CapTableError> {
    if generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id)) {
        return Err(CapTableError);
    }
    let table_index = pid_index(pid);
    let table = guard.table(pid).ok_or(CapTableError)?;
    let slot_preparation = table.slots.prepare(cap.res_id, require_vacant_resource)?;
    let slot_index = slot_preparation.index;
    let previous_slot = slot_preparation.previous;
    let publication_epoch = guard.allocate_publication_epoch()?;
    let published_slot = CapSlot {
        cap,
        namespace,
        domain,
        publication_epoch,
        valid: true,
    };
    drop(slot_preparation.install(&mut guard.tables[table_index].slots));
    guard.tables[table_index].slots[slot_index] = published_slot;
    drop(guard);
    Ok(CapTablePublicationCustodyV1 {
        owner_pid: pid,
        table_index,
        slot_index,
        previous_slot,
        published_slot,
        armed: true,
        _not_send_sync: PhantomData,
    })
}

pub(crate) fn insert_with_publication_custody(
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<CapTablePublicationCustodyV1, CapTableError> {
    if !runtime_generation_is_published_exact(pid)
        || generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
    {
        return Err(CapTableError);
    }
    prepare_publication_with_guard(
        CAP_TABLES.lock(),
        pid,
        cap,
        namespace,
        domain,
        require_vacant_resource,
    )
}

pub(crate) fn reserve_hidden_publication(
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<CapTableHiddenPublicationReservationV1, CapTableError> {
    if !runtime_generation_is_published_exact(pid)
        || generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
    {
        return Err(CapTableError);
    }
    reserve_hidden_publication_with_guard(
        CAP_TABLES.lock(),
        pid,
        cap,
        namespace,
        domain,
        require_vacant_resource,
    )
}

/// One fresh IRQ RES claim kept linear until the boot publisher commits its
/// matching CAP slot. Authentication needs this real metadata before signing.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct InitialFirmwareIrqClaimV1 {
    capability: Capability,
    claim: Option<
        crate::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { crate::cap::res_table::RES_TABLE_SIZE },
        >,
    >,
}
#[cfg(any(test, target_arch = "aarch64"))]
impl InitialFirmwareIrqClaimV1 {
    pub(crate) fn prepare(owner: u32, intid: u32) -> Option<Self> {
        if !abi::proc::exact_pid_identity_is_valid_v1(owner) || !(32..256).contains(&intid) {
            return None;
        }
        let resource = ResId::try_make(1, intid)?;
        let claim = crate::RES_TABLE
            .claim_with_publication_custody(resource, owner)
            .ok()?;
        let authority = claim.newly_acquired_authority_exact(resource, owner)?;
        let capability = Capability {
            res_id: resource.0,
            rights: abi::pci_irq::RIGHTS,
            mac: crate::cap::make_mac(resource.0, abi::pci_irq::RIGHTS),
        };
        if !crate::cap::verify_with_authority(&capability, authority) {
            return None;
        }
        Some(Self {
            capability,
            claim: Some(claim),
        })
    }
    pub(crate) fn capability(&self) -> Capability {
        self.capability
    }
    pub(crate) fn authority_exact(
        &self,
        owner: u32,
    ) -> Option<crate::cap::res_table::ResAuthoritySnapshotV1> {
        self.claim
            .as_ref()?
            .newly_acquired_authority_exact(ResId::new(self.capability.res_id), owner)
    }
    pub(crate) fn into_publication_custody(
        mut self,
    ) -> crate::cap::res_table::ResClaimPublicationCustodyV1<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    > {
        self.claim
            .take()
            .unwrap_or_else(|| cap_table_publication_fail_stop())
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn reserve_hidden_ram_batch_publication(
    pid: u32,
    caps: &[Capability],
    namespace: NamespaceId,
    domain: CapabilityDomain,
) -> Result<CapTableHiddenRamBatchReservationV1, CapTableError> {
    if !runtime_generation_is_published_exact(pid) {
        return Err(CapTableError);
    }
    reserve_hidden_ram_batch_with_guard(CAP_TABLES.lock(), pid, caps, namespace, domain)
}

#[cfg(any(test, target_arch = "aarch64"))]
fn reserve_hidden_ram_batch_with_guard(
    guard: MutexGuard<'static, CapTableSet>,
    pid: u32,
    caps: &[Capability],
    namespace: NamespaceId,
    domain: CapabilityDomain,
) -> Result<CapTableHiddenRamBatchReservationV1, CapTableError> {
    let table_index = pid_index(pid);
    let table = guard.table(pid).ok_or(CapTableError)?;
    let preparation =
        table
            .slots
            .prepare_ram_batch(caps, namespace, domain, guard.next_publication_epoch)?;
    Ok(CapTableHiddenRamBatchReservationV1 {
        guard,
        pid,
        table_index,
        preparation,
        _not_send_sync: PhantomData,
    })
}

pub(crate) fn reserve_execution_lifecycle_binding_cap_slot_hidden_v1(
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<ExecutionLifecycleBindingCapSlotReservationV1, CapTableError> {
    let resource = ResId::new(cap.res_id);
    if !abi::proc::exact_pid_identity_is_valid_v1(pid)
        || !runtime_generation_is_published_exact(pid)
        || resource.ty() != abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
        || resource.payload() == 0
        || cap.rights
            != abi::protected_endpoint::PROTECTED_ENDPOINT_EXECUTION_LIFECYCLE_BINDING_RIGHTS_V1
        || namespace.is_unbound()
        || authority.meta.owner != pid
        || authority.meta.generation == 0
        || authority.incarnation == 0
        || !crate::cap::verify_with_authority(&cap, authority)
    {
        return Err(CapTableError);
    }
    let inner = reserve_hidden_publication_with_guard(
        CAP_TABLES.lock(),
        pid,
        cap,
        namespace,
        CapabilityDomain::PID,
        true,
    )?;
    Ok(ExecutionLifecycleBindingCapSlotReservationV1 {
        inner: Some(inner),
        capability: cap,
        namespace,
        _not_send_sync: PhantomData,
    })
}

pub(crate) fn execution_lifecycle_binding_publication_is_exact_v1(
    identity: CapTablePublicationIdentityV1,
    namespace: NamespaceId,
) -> bool {
    if namespace.is_unbound() {
        return false;
    }
    let guard = CAP_TABLES.lock();
    guard
        .tables
        .get(pid_index(identity.owner_pid))
        .is_some_and(|table| {
            table.owner_pid == identity.owner_pid
                && table.phase == CAP_TABLE_ACTIVE
                && table.slots.iter().any(|slot| {
                    slot.valid
                        && slot.cap == identity.cap
                        && slot.publication_epoch == identity.publication_epoch
                        && slot.namespace == namespace
                        && slot.domain == CapabilityDomain::PID
                })
        })
}

fn reserve_hidden_publication_with_guard(
    guard: MutexGuard<'static, CapTableSet>,
    pid: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<CapTableHiddenPublicationReservationV1, CapTableError> {
    let table_index = pid_index(pid);
    let table = guard.table(pid).ok_or(CapTableError)?;
    let slot_preparation = table.slots.prepare(cap.res_id, require_vacant_resource)?;
    let slot_index = slot_preparation.index;
    let previous_slot = slot_preparation.previous;
    // CAP_TABLES remains exclusively held until commit/drop, so this epoch is
    // reserved without mutating global state. Drop is therefore a literal
    // byte-for-byte no-op; commit advances the epoch and publishes the slot in
    // one infallible guard-held suffix.
    let publication_epoch = guard.next_publication_epoch;
    let next_publication_epoch_after_commit = publication_epoch
        .checked_add(1)
        .filter(|_| publication_epoch != 0)
        .ok_or(CapTableError)?;
    let reserved_slot = CapSlot {
        cap,
        namespace,
        domain,
        publication_epoch,
        valid: true,
    };
    Ok(CapTableHiddenPublicationReservationV1 {
        guard: Some(guard),
        owner_pid: pid,
        table_index,
        slot_index,
        previous_slot,
        slot_preparation: Some(slot_preparation),
        reserved_slot,
        next_publication_epoch_after_commit,
        _not_send_sync: PhantomData,
    })
}

fn protected_endpoint_target_projection_shape_is_exact(
    local_role: abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1,
    projections: &[CapTableUnpublishedProjectionV1],
) -> bool {
    if projections.len() != PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
        return false;
    }
    for index in 0..PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
        let projection = projections[index];
        let resource = ResId::new(projection.cap.res_id);
        let expected_type =
            if index < abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
            } else {
                abi::capability::EVENT_TX_RESOURCE_TYPE_V1
            };
        let expected_rights =
            if index < abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1 {
                abi::protected_endpoint::protected_endpoint_region_rights_v1(
                    (index + 1) as u16,
                    local_role as u16,
                )
            } else {
                let direction_role = if index
                    == abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
                {
                    abi::protected_endpoint::ProtectedEndpointRegionRoleV1::RequestData as u16
                } else {
                    abi::protected_endpoint::ProtectedEndpointRegionRoleV1::ResponseData as u16
                };
                abi::protected_endpoint::protected_endpoint_eventtx_rights_v1(
                    direction_role,
                    local_role as u16,
                )
            };
        if resource.ty() != expected_type
            || resource.payload() == 0
            || expected_rights != Some(projection.cap.rights)
            || projection.domain != CapabilityDomain::PID
            || projection.namespace.is_unbound()
            || projections[..index]
                .iter()
                .any(|prior| prior.namespace != projection.namespace)
            || !crate::cap::verify_with_authority(&projection.cap, projection.authority)
            || projections[..index]
                .iter()
                .any(|prior| prior.cap.res_id == projection.cap.res_id)
        {
            return false;
        }
    }
    true
}

/// Reserve both target-local exact-six batches under one `CAP_TABLES` guard.
///
/// This is intentionally not a single-target publication API. The two slices
/// are executable 5/7-entry negative inputs, but no table mutation occurs
/// unless both targets have exactly six free slots, complementary canonical
/// rights, PID-domain namespaces, and the same six exact RES incarnations.
pub(crate) fn reserve_unpublished_protected_endpoint_pair_exact(
    preflight: CapTableUnpublishedEndpointPairPreflightV1,
    producer: &CapTableUnpublishedGenerationBindingV1<'_>,
    consumer: &CapTableUnpublishedGenerationBindingV1<'_>,
    producer_projections: &[CapTableUnpublishedProjectionV1],
    consumer_projections: &[CapTableUnpublishedProjectionV1],
) -> Result<CapTableUnpublishedEndpointPairReservationV1, CapTableError> {
    if producer.owner_pid() == consumer.owner_pid()
        || !producer.remains_exact_unpublished()
        || !consumer.remains_exact_unpublished()
        || !protected_endpoint_target_projection_shape_is_exact(
            abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1::Producer,
            producer_projections,
        )
        || !protected_endpoint_target_projection_shape_is_exact(
            abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1::Consumer,
            consumer_projections,
        )
        || producer_projections
            .iter()
            .zip(consumer_projections.iter())
            .any(|(producer_projection, consumer_projection)| {
                producer_projection.cap.res_id != consumer_projection.cap.res_id
                    || producer_projection.authority != consumer_projection.authority
            })
    {
        return Err(CapTableError);
    }

    let producer_table_index = pid_index(producer.owner_pid());
    let consumer_table_index = pid_index(consumer.owner_pid());
    if producer_table_index == consumer_table_index
        || preflight.targets[0].identity != producer.identity()
        || preflight.targets[1].identity != consumer.identity()
        || preflight.targets[0].table_index != producer_table_index
        || preflight.targets[1].table_index != consumer_table_index
    {
        return Err(CapTableError);
    }
    let guard = CAP_TABLES.lock();
    if guard.next_publication_epoch != preflight.next_publication_epoch {
        return Err(CapTableError);
    }
    for target in preflight.targets {
        let Some(table) = guard.tables.get(target.table_index) else {
            return Err(CapTableError);
        };
        let Ok(valid_slot_count) =
            u16::try_from(table.slots.control.iter().filter(|slot| slot.valid).count())
        else {
            return Err(CapTableError);
        };
        if valid_slot_count != target.valid_slot_count
            || table.protected_endpoint_slot_count != target.protected_endpoint_slot_count
        {
            return Err(CapTableError);
        }
    }
    let first_epoch = guard.next_publication_epoch;
    let next_publication_epoch_after_commit = first_epoch
        .checked_add((PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 * 2) as u64)
        .filter(|_| first_epoch != 0)
        .ok_or(CapTableError)?;

    let build_target = |binding: &CapTableUnpublishedGenerationBindingV1<'_>,
                        table_index: usize,
                        projections: &[CapTableUnpublishedProjectionV1],
                        target_first_epoch: u64|
     -> Option<CapTableUnpublishedExactSixTargetV1> {
        let table = guard.tables.get(table_index)?;
        if table.owner_pid != binding.owner_pid()
                || table.phase != CAP_TABLE_RESERVED
                || usize::from(table.protected_endpoint_slot_count)
                    + PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1
                    > abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
                || projections
                    .iter()
                    .any(|projection| table.resource_slot_index(projection.cap.res_id).is_some())
            {
                return None;
            }

        let mut slot_indices = [usize::MAX; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1];
        let mut found = 0usize;
        for (slot_index, slot) in table.slots.control.iter().enumerate() {
            if !slot.valid {
                slot_indices[found] = slot_index;
                found += 1;
                if found == PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
                    break;
                }
            }
        }
        if found != PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 {
            return None;
        }
        let previous_slots = core::array::from_fn(|index| table.slots[slot_indices[index]]);
        let published_slots = core::array::from_fn(|index| {
            let projection = projections[index];
            CapSlot {
                cap: projection.cap,
                namespace: projection.namespace,
                domain: projection.domain,
                publication_epoch: target_first_epoch + index as u64,
                valid: true,
            }
        });
        let authorities = core::array::from_fn(|index| projections[index].authority);
        Some(CapTableUnpublishedExactSixTargetV1 {
            identity: binding.identity(),
            table_index,
            slot_indices,
            previous_slots,
            published_slots,
            authorities,
        })
    };

    let Some(producer_target) = build_target(
        producer,
        producer_table_index,
        producer_projections,
        first_epoch,
    ) else {
        return Err(CapTableError);
    };
    let Some(consumer_target) = build_target(
        consumer,
        consumer_table_index,
        consumer_projections,
        first_epoch + PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1 as u64,
    ) else {
        return Err(CapTableError);
    };
    Ok(CapTableUnpublishedEndpointPairReservationV1 {
        guard: Some(guard),
        targets: [producer_target, consumer_target],
        next_publication_epoch_after_commit,
        _not_send_sync: PhantomData,
    })
}

pub(crate) fn prepare_exact_removal(
    pid: u32,
    cap: Capability,
) -> Result<CapTableExactRemovalCustodyV1, CapTableError> {
    if generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id)) {
        return Err(CapTableError);
    }
    prepare_exact_removal_inner(pid, cap, None, true)
}

pub(crate) fn prepare_exact_publication_removal(
    identity: CapTablePublicationIdentityV1,
) -> Result<CapTableExactRemovalCustodyV1, CapTableError> {
    if generic_cap_table_mutation_denied_v1(ResId::new(identity.cap.res_id)) {
        return Err(CapTableError);
    }
    prepare_exact_removal_inner(
        identity.owner_pid,
        identity.cap,
        Some(identity.publication_epoch),
        true,
    )
}

fn prepare_exact_removal_inner(
    pid: u32,
    cap: Capability,
    expected_publication_epoch: Option<u64>,
    require_runtime_generation: bool,
) -> Result<CapTableExactRemovalCustodyV1, CapTableError> {
    if require_runtime_generation && !runtime_generation_is_published_exact(pid) {
        return Err(CapTableError);
    }
    let mut guard = CAP_TABLES.lock();
    let table_index = pid_index(pid);
    let table = guard.table(pid).ok_or(CapTableError)?;
    let slot_index = table.resource_slot_index(cap.res_id).ok_or(CapTableError)?;
    let removed_slot = table.slots[slot_index];
    if removed_slot.cap != cap
        || removed_slot.publication_epoch == 0
        || expected_publication_epoch
            .is_some_and(|expected| removed_slot.publication_epoch != expected)
    {
        return Err(CapTableError);
    }
    guard.tables[table_index].slots[slot_index] = CapSlot::vacant();
    Ok(CapTableExactRemovalCustodyV1 {
        guard,
        table_index,
        slot_index,
        removed_slot,
        committed: false,
        _not_send_sync: PhantomData,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapTablePublicationRemovalVerdictV1 {
    /// The exact epoch-bound publication was present and is now removed.
    Removed,
    /// Under the same active CAP lock, the resource was absent or a different
    /// publication occupied it. The stale lease must not remove that newer
    /// publication, but its own publication is conclusively no longer live.
    SupersededOrAbsent,
    /// Runtime-generation or CapTable state could not prove either outcome.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapTablePublicationPresenceVerdictV1 {
    /// The exact epoch-bound publication is resident in the active table.
    Exact,
    /// Under the same active CAP lock, the resource was absent or a different
    /// publication occupied it. The stale lease no longer owns publication
    /// custody and must not remove the newer slot.
    SupersededOrAbsent,
    /// Runtime-generation or CapTable state could not prove either outcome.
    Busy,
}

pub(crate) fn publication_presence(
    identity: CapTablePublicationIdentityV1,
) -> CapTablePublicationPresenceVerdictV1 {
    publication_presence_inner(identity, true)
}

fn publication_presence_inner(
    identity: CapTablePublicationIdentityV1,
    require_runtime_generation: bool,
) -> CapTablePublicationPresenceVerdictV1 {
    if require_runtime_generation && !runtime_generation_is_published_exact(identity.owner_pid) {
        return CapTablePublicationPresenceVerdictV1::Busy;
    }
    let guard = CAP_TABLES.lock();
    let Some(table) = guard.tables.get(pid_index(identity.owner_pid)) else {
        return CapTablePublicationPresenceVerdictV1::Busy;
    };
    if table.owner_pid != identity.owner_pid || table.phase != CAP_TABLE_ACTIVE {
        return CapTablePublicationPresenceVerdictV1::Busy;
    }
    let Some(slot_index) = table.resource_slot_index(identity.cap.res_id) else {
        return CapTablePublicationPresenceVerdictV1::SupersededOrAbsent;
    };
    let slot = table.slots[slot_index];
    if slot.cap == identity.cap && slot.publication_epoch == identity.publication_epoch {
        CapTablePublicationPresenceVerdictV1::Exact
    } else {
        CapTablePublicationPresenceVerdictV1::SupersededOrAbsent
    }
}

pub(crate) fn reconcile_publication_removal(
    identity: CapTablePublicationIdentityV1,
) -> CapTablePublicationRemovalVerdictV1 {
    if generic_cap_table_mutation_denied_v1(ResId::new(identity.cap.res_id)) {
        return CapTablePublicationRemovalVerdictV1::Busy;
    }
    reconcile_publication_removal_inner(identity, true)
}

fn reconcile_publication_removal_inner(
    identity: CapTablePublicationIdentityV1,
    require_runtime_generation: bool,
) -> CapTablePublicationRemovalVerdictV1 {
    if require_runtime_generation && !runtime_generation_is_published_exact(identity.owner_pid) {
        return CapTablePublicationRemovalVerdictV1::Busy;
    }
    let mut guard = CAP_TABLES.lock();
    let Some(table) = guard.tables.get_mut(pid_index(identity.owner_pid)) else {
        return CapTablePublicationRemovalVerdictV1::Busy;
    };
    if table.owner_pid != identity.owner_pid || table.phase != CAP_TABLE_ACTIVE {
        return CapTablePublicationRemovalVerdictV1::Busy;
    }
    let Some(slot_index) = table.resource_slot_index(identity.cap.res_id) else {
        return CapTablePublicationRemovalVerdictV1::SupersededOrAbsent;
    };
    let slot = table.slots[slot_index];
    if slot.cap != identity.cap || slot.publication_epoch != identity.publication_epoch {
        return CapTablePublicationRemovalVerdictV1::SupersededOrAbsent;
    }
    table.slots[slot_index] = CapSlot::vacant();
    CapTablePublicationRemovalVerdictV1::Removed
}

pub(crate) fn contains_exact(pid: u32, cap: Capability) -> bool {
    if !runtime_generation_is_published_exact(pid) {
        return false;
    }
    CAP_TABLES
        .lock()
        .get(pid, cap.res_id)
        .is_some_and(|slot| slot.cap == cap)
}

pub fn contains(pid: u32, res: ResId) -> bool {
    if !runtime_generation_is_published_exact(pid) || generic_cap_table_observation_denied_v1(res) {
        return false;
    }
    CAP_TABLES.lock().contains(pid, res.0)
}

pub fn lookup(pid: u32, res: ResId) -> Option<CapSnapshot> {
    if !runtime_generation_is_published_exact(pid) || generic_cap_table_observation_denied_v1(res) {
        return None;
    }
    CAP_TABLES.lock().get(pid, res.0).map(|slot| CapSnapshot {
        cap: slot.cap,
        namespace: slot.namespace,
        domain: slot.domain,
    })
}

#[cfg(test)]
pub(crate) fn publication_epoch_for_test(pid: u32, res: ResId) -> Option<u64> {
    CAP_TABLES
        .lock()
        .get(pid, res.0)
        .map(|slot| slot.publication_epoch)
}

/// Reserve an exact resident source CapSlot and one destination publication
/// slot while the caller already owns the matching RES generation guard.
/// This function intentionally acquires only CAP_TABLES; callers preserve the
/// required RES_TABLE -> CAP_TABLES lock order.
pub(crate) fn prepare_exact_transfer(
    from: u32,
    to: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<CapTableTransferPublicationV1, CapTableError> {
    if !runtime_generation_is_published_exact(from)
        || !runtime_generation_is_published_exact(to)
        || generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
    {
        return Err(CapTableError);
    }
    prepare_exact_transfer_with_guard(
        CAP_TABLES.lock(),
        from,
        to,
        cap,
        namespace,
        domain,
        resource_authority,
    )
}

fn prepare_exact_transfer_with_guard(
    mut guard: MutexGuard<'static, CapTableSet>,
    from: u32,
    to: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    resource_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
) -> Result<CapTableTransferPublicationV1, CapTableError> {
    if generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
        || resource_authority.meta.owner != from
        || resource_authority.meta.generation == 0
        || resource_authority.incarnation == 0
    {
        return Err(CapTableError);
    }
    let source_table_index = pid_index(from);
    let destination_table_index = pid_index(to);
    let source_table = guard.table(from).ok_or(CapTableError)?;
    let source_slot_index = source_table
        .resource_slot_index(cap.res_id)
        .ok_or(CapTableError)?;
    let source_slot = source_table.slots[source_slot_index];
    if source_slot.cap != cap {
        return Err(CapTableError);
    }
    let destination_table = guard.table(to).ok_or(CapTableError)?;
    let preparation = destination_table.slots.prepare(cap.res_id, false)?;
    let destination_slot_index = preparation.index;
    let destination_slot = preparation.previous;
    let publication_epoch = guard.allocate_publication_epoch()?;
    let destination_previous_ram =
        preparation.install(&mut guard.tables[destination_table_index].slots);

    guard.tables[source_table_index].slots[source_slot_index] = CapSlot::vacant();
    if destination_table_index != source_table_index || destination_slot_index != source_slot_index
    {
        guard.tables[destination_table_index].slots[destination_slot_index] = CapSlot::vacant();
    }

    Ok(CapTableTransferPublicationV1 {
        guard,
        source_table_index,
        source_slot_index,
        source_slot,
        destination_table_index,
        destination_slot_index,
        destination_slot,
        destination_previous_ram,
        published_slot: CapSlot {
            cap,
            namespace,
            domain,
            publication_epoch,
            valid: true,
        },
        resource_authority,
        successor_pid: to,
        committed: false,
        _not_send_sync: PhantomData,
    })
}

/// Copy one exact resident D-right CapSlot. The single CAP_TABLES critical
/// section validates the source token, destination generation, and capacity
/// before publishing, so a stale token or terminal seal cannot authorize a
/// delegation.
pub(crate) fn delegate_exact_with_publication_custody(
    from: u32,
    to: u32,
    cap: Capability,
    namespace: NamespaceId,
    domain: CapabilityDomain,
    require_vacant_resource: bool,
) -> Result<CapTablePublicationCustodyV1, CapTableError> {
    if !runtime_generation_is_published_exact(from)
        || !runtime_generation_is_published_exact(to)
        || generic_cap_table_mutation_denied_v1(ResId::new(cap.res_id))
    {
        return Err(CapTableError);
    }
    let guard = CAP_TABLES.lock();
    let source = guard
        .table(from)
        .and_then(|table| table.get(cap.res_id))
        .ok_or(CapTableError)?;
    if source.cap != cap {
        return Err(CapTableError);
    }
    prepare_publication_with_guard(guard, to, cap, namespace, domain, require_vacant_resource)
}

pub fn snapshot(pid: u32, out: &mut [CapSnapshot]) -> usize {
    if !runtime_generation_is_published_exact(pid) {
        return 0;
    }
    CAP_TABLES.lock().snapshot(pid, out)
}

/// One coherent resident observation, with bounded caller-requested output.
/// The total count and copied prefix are captured under the same table guard.
pub fn snapshot_owned_v1(
    pid: u32,
    capacity: usize,
) -> Result<(Vec<CapSnapshot>, usize), CapTableError> {
    if !runtime_generation_is_published_exact(pid) {
        return Ok((Vec::new(), 0));
    }
    CAP_TABLES.lock().snapshot_owned_v1(pid, capacity)
}

pub fn inherit_delegable(from: u32, to: u32) -> usize {
    if !runtime_generation_is_published_exact(from) || !runtime_generation_is_published_exact(to) {
        return 0;
    }
    CAP_TABLES.lock().inherit_delegable(from, to)
}

#[cfg(test)]
pub fn remove(pid: u32, res: ResId) {
    if !runtime_generation_is_published_exact(pid) || generic_cap_table_mutation_denied_v1(res) {
        return;
    }
    CAP_TABLES.lock().remove(pid, res.0);
}

#[cfg(test)]
pub fn clear_pid(pid: u32) {
    if !runtime_generation_is_published_exact(pid) {
        return;
    }
    let mut guard = CAP_TABLES.lock();
    let Some(table) = guard.tables.get(pid_index(pid)) else {
        return;
    };
    if table.owner_pid != pid || table.cohort_root != 0 || table.cohort_root_generation != 0 {
        return;
    }
    if table
        .slots
        .iter()
        .any(|slot| slot.valid && generic_cap_table_mutation_denied_v1(ResId::new(slot.cap.res_id)))
    {
        return;
    }
    guard.clear_pid(pid);
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_replacement_cap_backend_preserves_actual_slot_on_busy_and_abort() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        // This uses the production domain backend, not a forged selector
        // binding, a hardware writer, or proof that the common CAS executed.
        use super::*;
        let pid = 0x1be1;
        let old_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7a00_0000,
            31,
            u64::from(pid),
        )
        .unwrap();
        let new_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7b00_0000,
            32,
            u64::from(pid),
        )
        .unwrap();
        let index = pid_index(pid);
        let mut cap = Capability::empty();
        cap.res_id = 0x124e1;
        {
            let mut tables = CAP_TABLES.lock();
            let table = &mut tables.tables[index];
            assert_eq!(table.phase, CAP_TABLE_FREE);
            table.owner_pid = pid;
            table.phase = CAP_TABLE_ACTIVE;
            table.cohort_root = old_id.root();
            table.cohort_root_generation = old_id.root_generation();
            let slot = table.slots.prepare(cap.res_id, false).unwrap();
            table.publish_prepared(
                slot,
                cap,
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
                17,
            );
        }
        let mut owner = CapTableCohortGenerationCustodyV1 {
            identity: old_id,
            phase: CapTableCohortCustodyPhaseV1::VisibleRetained,
            armed: true,
            _not_sync: PhantomData,
        };
        owner = match owner.prepare_image_replacement_bound(new_id, old_id) {
            Err((owner, reason)) => {
                assert_eq!(reason, CapTableImagePrepareError::IdentityMismatch);
                owner
            }
            Ok(_) => panic!("foreign predecessor owner accepted"),
        };
        for wrong in [
            old_id,
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid + 0x1000,
                new_id.root(),
                32,
                u64::from(pid + 0x1000),
            )
            .unwrap(),
        ] {
            owner = match owner.prepare_image_replacement_bound(old_id, wrong) {
                Err((owner, reason)) => {
                    assert_eq!(reason, CapTableImagePrepareError::IdentityMismatch);
                    owner
                }
                Ok(_) => panic!("foreign/same-root transfer accepted"),
            };
        }
        let held = CAP_TABLES.lock();
        owner = match owner.prepare_image_replacement_bound(old_id, new_id) {
            Err((owner, reason)) => {
                assert_eq!(reason, CapTableImagePrepareError::WriterContended);
                owner
            }
            Ok(_) => panic!("existing CapTable writer ignored"),
        };
        drop(held);
        let mut prepared = match owner.prepare_image_replacement_bound(old_id, new_id) {
            Ok(prepared) => prepared,
            Err(_) => panic!("exact CapTable writer"),
        };
        prepared.materialize_hidden_infallible();
        assert!(CAP_TABLES.try_lock().is_none());
        let table = &prepared.writer.as_ref().unwrap().tables[index];
        let slot = table.get(cap.res_id).unwrap();
        assert!(
            slot.cap == cap
                && slot.namespace == NamespaceId::root()
                && slot.domain == CapabilityDomain::GENERIC
                && slot.publication_epoch == 17
        );
        assert_eq!(table.cohort_root, new_id.root());
        let owner = prepared.rollback_before_selector();
        assert_eq!(owner.identity(), old_id);
        {
            let mut tables = CAP_TABLES.lock();
            let table = &mut tables.tables[index];
            assert_eq!(table.cohort_root, old_id.root());
            assert_eq!(table.cohort_root_generation, old_id.root_generation());
            let slot = table.get(cap.res_id).unwrap();
            assert!(
                slot.cap == cap
                    && slot.namespace == NamespaceId::root()
                    && slot.domain == CapabilityDomain::GENERIC
                    && slot.publication_epoch == 17
            );
            table.clear_publications_for_terminal_commit();
        }
        owner.finish_after_terminal_infallible();
    }

    impl CapTableCohortObservationV1 {
        fn into_empty_ram_table_for_test(self) -> CapTable {
            assert!(self.ram_vacant);
            let mut table = CapTable::new();
            table.owner_pid = self.owner_pid;
            table.phase = self.phase;
            table.protected_endpoint_slot_count = self.protected_endpoint_slot_count;
            table.cohort_root = self.cohort_root;
            table.cohort_root_generation = self.cohort_root_generation;
            table.cohort_pair_peer_pid = self.cohort_pair_peer_pid;
            table.cohort_pair_ordinal = self.cohort_pair_ordinal;
            table.slots.control = self.slots;
            table
        }
    }
    use super::*;

    // Binding tests in protected_endpoint publish for other PIDs under the shared
    // RES fixture. Take that fixture after this lock when relying on the global
    // publication epoch across separate CAP_TABLES critical sections.
    pub(super) static CAP_TABLE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn initial_irq_token_authenticates_now(cap: Capability) -> bool {
        crate::RES_TABLE
            .authentication_snapshot_of(ResId::new(cap.res_id))
            .is_some_and(|authority| crate::cap::verify_with_authority(&cap, authority))
    }

    #[test]
    fn initial_firmware_irq_claim_signs_real_metadata_and_commits_same_custody() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|owner, namespace| {
            let resource = ResId::try_make(1, 252).unwrap();
            let held = InitialFirmwareIrqClaimV1::prepare(owner, 252).unwrap();
            let cap = held.capability();
            let authority = held.authority_exact(owner).unwrap();
            assert!(crate::cap::verify_with_authority(&cap, authority));
            assert!(initial_irq_token_authenticates_now(cap));
            assert!(lookup(owner, resource).is_none());
            assert!(InitialFirmwareIrqClaimV1::prepare(owner, 252).is_none());
            assert!(InitialFirmwareIrqClaimV1::prepare(owner + 1, 252).is_none());
            let publication = reserve_hidden_publication(
                owner,
                cap,
                namespace,
                abi::capability::CapabilityDomain::PID,
                true,
            )
            .unwrap();
            publication.commit_infallible_with_resource_claim(held.into_publication_custody());
            assert_eq!(crate::RES_TABLE.owner_of(resource), Some(owner));
            assert_eq!(lookup(owner, resource).unwrap().cap, cap);
            // An existing same-owner claim is not permission to mint again.
            assert!(InitialFirmwareIrqClaimV1::prepare(owner, 252).is_none());
            assert_eq!(lookup(owner, resource).unwrap().cap, cap);
            // Fixture cleanup only; no runtime IRQ teardown is inferred.
            reset_test_tables(&[owner]);
            crate::RES_TABLE.release(resource, owner).unwrap();
        });
    }

    #[test]
    fn initial_firmware_irq_claim_rollback_invalidates_old_token_before_new_incarnation() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|owner, _| {
            assert!(InitialFirmwareIrqClaimV1::prepare(0, 251).is_none());
            assert!(InitialFirmwareIrqClaimV1::prepare(owner, 31).is_none());
            let first = InitialFirmwareIrqClaimV1::prepare(owner, 251).unwrap();
            let old = first.capability();
            assert!(initial_irq_token_authenticates_now(old));
            drop(first); // known unpublished prefix rolls back the exact claim
            assert!(!initial_irq_token_authenticates_now(old));
            let second = InitialFirmwareIrqClaimV1::prepare(owner, 251).unwrap();
            let current = second.capability();
            let old_mac = old.mac;
            let current_mac = current.mac;
            assert_ne!(old_mac, current_mac);
            assert!(!crate::cap::verify_with_authority(
                &old,
                second.authority_exact(owner).unwrap()
            ));
            assert!(initial_irq_token_authenticates_now(current));
            drop(second);
            assert!(!initial_irq_token_authenticates_now(current));
        });
    }

    #[test]
    fn page_transaction_rejects_bad_operands_even_behind_a_held_resource() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        use crate::cap::res_table::ResTableError;
        use abi::errno::{EBUSY, EPERM};
        type Authority = ExactCapabilityMutationAuthorityV1;
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|holder, namespace| {
            let rights = (crate::cap::Rights::R | crate::cap::Rights::W).bits();
            let requests: [_; 5] = core::array::from_fn(|index| {
                let res = ResId::new(0x00da7800 + index as u32);
                crate::RES_TABLE.claim(res, holder).unwrap();
                let cap = Capability {
                    res_id: res.0,
                    rights,
                    mac: crate::cap::make_mac(res.0, rights),
                };
                CAP_TABLES
                    .lock()
                    .insert(holder, cap, namespace, CapabilityDomain::GENERIC)
                    .unwrap();
                ExactCapabilityMutationRequestV1::resident(holder, cap, rights)
            });
            let resource = ResId::new(requests[1].capability.res_id);
            let snapshot = crate::RES_TABLE.authority_snapshot_of(resource).unwrap();
            let held = crate::RES_TABLE
                .reserve_authority(resource, snapshot)
                .unwrap();
            assert_eq!(
                Authority::try_capture(&requests).err(),
                Some(ExactCaptureError::SnapshotLocked)
            );
            assert!(Authority::capture(&requests).is_none());
            let check = |batch: &[ExactCapabilityMutationRequestV1]| {
                Authority::capture_for_page_transaction(batch).err()
            };
            assert_eq!(check(&requests), Some(EBUSY));
            let pin_error = ExactCaptureError::Pin(
                crate::RES_TABLE
                    .pin_dependency_authority(resource, snapshot)
                    .err()
                    .unwrap(),
            );
            assert_eq!(pin_error, ExactCaptureError::Pin(ResTableError::Locked));
            assert_eq!(
                Authority::page_transaction_errno(pin_error, &requests),
                EBUSY
            );
            for error in [
                ExactCaptureError::Invalid,
                ExactCaptureError::Memory,
                ExactCaptureError::SnapshotUnavailable,
                ExactCaptureError::Changed,
                ExactCaptureError::Resident,
                ExactCaptureError::Pin(ResTableError::OwnerMismatch),
                ExactCaptureError::Pin(ResTableError::Race),
                ExactCaptureError::Pin(ResTableError::NotFound),
                ExactCaptureError::Pin(ResTableError::DependencyPinned),
                ExactCaptureError::Pin(ResTableError::GenerationExhausted),
            ] {
                assert_eq!(Authority::page_transaction_errno(error, &requests), EPERM);
            }
            assert_eq!(check(&[]), Some(EPERM));
            for index in 0..requests.len() {
                for mutation in 0..6 {
                    let mut batch = requests;
                    let wrong = &mut batch[index];
                    match mutation {
                        0 => wrong.capability.mac ^= 1,
                        1 => wrong.holder_pid = holder + 1,
                        2 => wrong.required_rights |= crate::cap::Rights::X.bits(),
                        3 => wrong.expected_scope = Some((namespace, CapabilityDomain::PID)),
                        4 => wrong.capability.res_id = 0x00da78ff,
                        _ => wrong.capability.rights |= crate::cap::Rights::X.bits(),
                    }
                    assert_eq!(check(&batch), Some(EPERM));
                    assert_eq!(Authority::page_transaction_errno(pin_error, &batch), EPERM);
                }
            }
            drop(held);
            assert_eq!(
                crate::RES_TABLE.authority_snapshot_of(resource),
                Some(snapshot)
            );
            let granted = Authority::capture_for_page_transaction(&requests).unwrap();
            assert_eq!(
                granted.resource_owner_for(requests[1].capability),
                Some(holder)
            );
            assert_eq!(
                crate::RES_TABLE.release(resource, holder),
                Err(ResTableError::DependencyPinned)
            );
            drop(granted);

            // Removing a later resident slot with its MAC still valid must
            // also suppress a busy indication on the earlier resource.
            remove(holder, ResId::new(requests[4].capability.res_id));
            let held = crate::RES_TABLE
                .reserve_authority(resource, snapshot)
                .unwrap();
            assert_eq!(check(&requests), Some(EPERM));
            drop(held);
            assert_eq!(check(&requests), Some(EPERM));
            for request in requests {
                let res = ResId::new(request.capability.res_id);
                remove(holder, res);
                crate::RES_TABLE.release(res, holder).unwrap();
            }
        });
    }

    #[test]
    fn readonly_initial_image_cap_component_retains_source_and_rejects_escalation_and_replay() {
        // Actual local RES/CAP state; the architecture Creating/seal guard
        // and hardware/PTE effects remain separate validation boundaries.
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|creator, namespace| {
            let target = creator + 1;
            reset_test_tables(&[target]);
            assert!(crate::sched::config::claim_generation(target));
            assert!(crate::sched::config::publish_generation(target));
            crate::namespace::assign(target, abi::namespace::NamespaceConfig::root()).unwrap();
            activate(&mut CAP_TABLES.lock(), target);
            let source_res = ResId::new(0x00da7711);
            let root_res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target);
            crate::RES_TABLE.claim(source_res, creator).unwrap();
            crate::RES_TABLE.claim(root_res, target).unwrap();
            let rights = (crate::cap::Rights::R
                | crate::cap::Rights::W
                | crate::cap::Rights::D
                | crate::cap::Rights::S)
                .bits();
            let source = Capability {
                res_id: source_res.0,
                rights,
                mac: crate::cap::make_mac(source_res.0, rights),
            };
            let root = Capability {
                res_id: root_res.0,
                rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: crate::cap::make_mac(root_res.0, abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1),
            };
            CAP_TABLES
                .lock()
                .insert(creator, source, namespace, CapabilityDomain::GENERIC)
                .unwrap();
            CAP_TABLES
                .lock()
                .insert(target, root, namespace, CapabilityDomain::PID)
                .unwrap();
            let source_request = ExactCapabilityMutationRequestV1::resident(
                creator,
                source,
                (crate::cap::Rights::R | crate::cap::Rights::D).bits(),
            );
            let caps = ExactCapabilityMutationAuthorityV1::capture(&[source_request]).unwrap();
            let preview =
                crate::cap::initial_image_readonly::preview(creator, source, &caps).unwrap();
            let preview_rights = preview.capability.rights;
            assert_eq!(preview_rights, crate::cap::Rights::R.bits());
            assert!(crate::cap::verify_with_authority(
                &preview.capability,
                caps.authority_for(source).unwrap()
            ));
            drop(caps);
            // Signed preview is not a resident Root alias or a map operand.
            assert!(
                ExactCapabilityMutationAuthorityV1::capture(&[
                    ExactCapabilityMutationRequestV1::resident(
                        creator,
                        preview.capability,
                        crate::cap::Rights::R.bits()
                    )
                ])
                .is_none()
            );
            let root_request = ExactCapabilityMutationRequestV1::scoped(
                target,
                root,
                crate::cap::Rights::M.bits(),
                namespace,
                CapabilityDomain::PID,
            );
            let mut caps =
                ExactCapabilityMutationAuthorityV1::capture(&[source_request, root_request])
                    .unwrap();
            let mut wrong = preview;
            wrong.resource_incarnation += 1;
            assert!(
                caps.publish_initial_image_readonly(creator, source, wrong, root, namespace)
                    .is_err()
            );
            assert!(
                caps.publish_initial_image_readonly(creator + 2, source, preview, root, namespace)
                    .is_err()
            );
            let mut wrong_root = root;
            wrong_root.mac ^= 1;
            assert!(
                caps.publish_initial_image_readonly(
                    creator, source, preview, wrong_root, namespace
                )
                .is_err()
            );
            let epoch = caps
                .publish_initial_image_readonly(creator, source, preview, root, namespace)
                .unwrap();
            assert_ne!(epoch, 0);
            // Represents a lost user output after the real insertion: vacancy
            // cannot be inferred and a second publication is rejected.
            assert!(
                caps.publish_initial_image_readonly(creator, source, preview, root, namespace)
                    .is_err()
            );
            drop(caps);
            {
                let guard = CAP_TABLES.lock();
                assert_eq!(
                    guard
                        .table(creator)
                        .unwrap()
                        .get(source.res_id)
                        .unwrap()
                        .cap,
                    source
                );
                assert_eq!(
                    guard.table(target).unwrap().get(source.res_id).unwrap().cap,
                    preview.capability
                );
            }
            assert!(
                ExactCapabilityMutationAuthorityV1::capture(&[
                    ExactCapabilityMutationRequestV1::resident(
                        target,
                        preview.capability,
                        (crate::cap::Rights::R | crate::cap::Rights::W).bits()
                    )
                ])
                .is_none()
            );
            assert!(
                ExactCapabilityMutationAuthorityV1::capture(&[
                    ExactCapabilityMutationRequestV1::resident(
                        target,
                        preview.capability,
                        crate::cap::Rights::D.bits()
                    )
                ])
                .is_none()
            );
            let readonly_request = ExactCapabilityMutationRequestV1::resident(
                target,
                preview.capability,
                crate::cap::Rights::R.bits(),
            );
            let held = ExactCapabilityMutationAuthorityV1::capture(&[readonly_request]).unwrap();
            assert_eq!(held.mapping_permissions_for_resource(source_res), Some(1));
            drop(held);
            let mixed =
                ExactCapabilityMutationAuthorityV1::capture(&[source_request, readonly_request])
                    .unwrap();
            assert_eq!(mixed.mapping_permissions_for_resource(source_res), None);
            drop(mixed);
            reset_test_tables(&[creator, target]);
            crate::RES_TABLE.release(source_res, creator).unwrap();
            crate::RES_TABLE.release(root_res, target).unwrap();
            crate::namespace::clear_pid(target);
            assert_eq!(
                crate::sched::config::release_generation(target),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
        });
    }

    #[test]
    fn iommu_binding_delegation_retains_target_publication_and_exact_dependencies() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|pid, namespace| {
            let target = pid + 1;
            reset_test_tables(&[target]);
            assert!(crate::sched::config::claim_generation(target));
            assert!(crate::sched::config::publish_generation(target));
            let target_namespace = NamespaceId::new(0xD672);
            crate::namespace::assign(
                target,
                abi::namespace::NamespaceConfig::new(
                    NamespaceId::root(),
                    NamespaceId::root(),
                    target_namespace,
                ),
            )
            .unwrap();
            activate(&mut CAP_TABLES.lock(), target);
            let resource = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, target);
            crate::RES_TABLE.claim(resource, target).unwrap();
            let rights = crate::cap::Rights::M.bits();
            let root = Capability {
                res_id: resource.0,
                rights,
                mac: crate::cap::make_mac(resource.0, rights),
            };
            CAP_TABLES
                .lock()
                .insert(target, root, target_namespace, CapabilityDomain::PID)
                .unwrap();
            let mirror = crate::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::<
                1,
            >::new();
            assert!(mirror.publish(0, target, 0x4000, 1));
            let pin = mirror.pin_exact(0, target, 0x4000, 1).unwrap();
            let rights = (crate::cap::Rights::R
                | crate::cap::Rights::W
                | crate::cap::Rights::M
                | crate::cap::Rights::D)
                .bits();
            let pages: Vec<_> = [(0x00D6_7512, target), (0x00D6_7513, pid)]
                .into_iter()
                .map(|(pfn, owner)| {
                    let resource = ResId::new(pfn);
                    crate::RES_TABLE.claim(resource, owner).unwrap();
                    let cap = Capability {
                        res_id: pfn,
                        rights,
                        mac: crate::cap::make_mac(pfn, rights),
                    };
                    CAP_TABLES
                        .lock()
                        .insert(target, cap, target_namespace, CapabilityDomain::PID)
                        .unwrap();
                    cap
                })
                .collect();
            let mut replaced = None;
            crate::iommu::authority::tests::binding_holder_lifecycle(
                pid,
                namespace,
                target,
                target_namespace,
                root,
                &pin,
                &pages,
                |replace, binding| {
                    let mut guard = CAP_TABLES.lock();
                    if replace {
                        let table = &guard.tables[pid_index(target)];
                        let index = table
                            .slots
                            .iter()
                            .position(|slot| slot.valid && slot.cap == binding)
                            .unwrap();
                        let previous = table.slots[index];
                        guard
                            .insert(target, binding, target_namespace, CapabilityDomain::PID)
                            .unwrap();
                        let newer = guard.tables[pid_index(target)].slots[index];
                        assert_ne!(newer.publication_epoch, previous.publication_epoch);
                        replaced = Some((index, previous, newer));
                    } else {
                        let (index, previous, newer) = replaced.take().unwrap();
                        assert!(
                            guard.tables[pid_index(target)].slots[index] == newer,
                            "rejected revoke must preserve newer holder"
                        );
                        guard.tables[pid_index(target)].slots[index] = previous;
                    }
                },
            );
            drop(pin);
            for (index, cap) in pages.iter().enumerate() {
                CAP_TABLES.lock().remove(target, cap.res_id);
                crate::RES_TABLE
                    .release(
                        ResId::new(cap.res_id),
                        if index == 0 { target } else { pid },
                    )
                    .unwrap();
            }
            assert!(
                CAP_TABLES.lock().tables[pid_index(target)]
                    .slots
                    .iter()
                    .all(|slot| !slot.valid || slot.cap == root)
            );
            CAP_TABLES.lock().remove(target, resource.0);
            crate::RES_TABLE.release(resource, target).unwrap();
            reset_test_tables(&[target]);
            crate::namespace::clear_pid(target);
            assert_eq!(
                crate::sched::config::release_generation(target),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
        });
    }

    #[test]
    fn one_resource_seen_in_two_incarnations_is_refused_before_pinning() {
        let seen = |payload| ExactCapabilityMutationResourceV1 {
            resource: ResId::make(0, payload),
            authority: sample_resource_authority(7),
        };
        let mut repeated = alloc::vec![seen(2), seen(1), seen(2)];
        assert!(canonicalize_mutation_resources(&mut repeated));
        assert!(repeated == [seen(1), seen(2)]);
        let mut stale = seen(1);
        stale.authority.incarnation += 1;
        let mut conflicting = alloc::vec![seen(1), stale];
        assert!(!canonicalize_mutation_resources(&mut conflicting));
    }

    #[test]
    fn iommu_bound_mapping_retains_page_until_exact_unmap() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        for unknown in [false, true] {
            iommu_test_holder(|pid, ns| {
                crate::iommu::authority::tests::bound_owned_page_mapping_lifetime(pid, ns, unknown)
            });
        }
        for count in [2, abi::iommu_control::MAX_MAP_RUN_PAGES_V2] {
            iommu_test_holder(|pid, ns| {
                crate::iommu::authority::tests::owned_run_mapping_lifetime(pid, ns, count, 0)
            });
        }
        for unknown_stage in [1, 2] {
            iommu_test_holder(|pid, ns| {
                crate::iommu::authority::tests::owned_run_mapping_lifetime(
                    pid,
                    ns,
                    2,
                    unknown_stage,
                )
            });
        }
    }

    #[test]
    fn iommu_resource_lifecycle_uses_full_cap_table_custody() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(crate::iommu::authority::tests::real_res_and_cap_lifecycle_enforces_kinds_ownership_and_exact_detach);
        iommu_test_holder(
            crate::iommu::authority::tests::cpu_consumer_busy_preserves_endpoint_authority_and_lane,
        );
    }

    #[test]
    fn iommu_activation_preparation_is_root_bound_retained_and_mutation_zero() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(|pid, ns| {
            let target = pid + 1;
            reset_test_tables(&[target]);
            assert!(crate::sched::config::claim_generation(target));
            assert!(crate::sched::config::publish_generation(target));
            crate::namespace::assign(target, abi::namespace::NamespaceConfig::root()).unwrap();
            activate(&mut CAP_TABLES.lock(), target);
            let target_ns = crate::namespace::binding_or_unbound(target).pid;
            crate::iommu::authority::tests::activation_preparation_retains_real_binding_custody_and_never_enables_dma(pid, ns, target, target_ns);
            reset_test_tables(&[target]);
            crate::namespace::clear_pid(target);
            assert_eq!(
                crate::sched::config::release_generation(target),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
        });
    }

    #[test]
    fn iommu_unknown_binding_is_unpublished_and_retains_resources() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        for missing in [false, true] {
            iommu_test_holder(|pid, ns| {
                crate::iommu::authority::tests::unknown_attach_keeps_real_resource_pins_and_never_publishes_binding(pid, ns, missing)
            });
        }
    }

    #[test]
    fn iommu_unknown_pci_read_blocks_further_reads_and_attachment() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        iommu_test_holder(
            crate::iommu::authority::tests::unknown_pci_read_quarantines_and_blocks_read_and_attach,
        );
    }

    pub(super) fn iommu_test_holder(test: impl FnOnce(u32, NamespaceId)) {
        static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x73c5);
        let generation = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let pid = (generation << abi::proc::PID_INDEX_BITS_V1) | 0x0e39;
        reset_test_tables(&[pid]);
        crate::cap::init_secret(&[0x6e; 32]);
        assert!(crate::sched::config::claim_generation(pid));
        assert!(crate::sched::config::publish_generation(pid));
        crate::namespace::assign(pid, abi::namespace::NamespaceConfig::root()).unwrap();
        activate(&mut CAP_TABLES.lock(), pid);
        let namespace = crate::namespace::binding_or_unbound(pid).pid;
        test(pid, namespace);
        assert!(
            CAP_TABLES.lock().tables[pid_index(pid)]
                .slots
                .iter()
                .all(|s| !s.valid
                    || ResId::new(s.cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2)
        );
        reset_test_tables(&[pid]);
        crate::namespace::clear_pid(pid);
        assert_eq!(
            crate::sched::config::release_generation(pid),
            crate::sched::config::GenerationReleaseOutcomeV1::Released
        );
    }

    struct ObservedRamEntryAllocator<'a> {
        inner: crate::memory::ram_resource::tests::Allocator,
        registry: &'a Mutex<
            crate::memory::ram_resource::RamBackingRegistryV1<
                'static,
                { crate::cap::res_table::RES_TABLE_SIZE },
            >,
        >,
        owner: u32,
        calls: usize,
        returns: usize,
    }

    impl crate::memory::ram_resource::RamPageAllocatorV1 for ObservedRamEntryAllocator<'_> {
        fn allocate_contiguous(
            &mut self,
            count: usize,
        ) -> Result<Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>, ()>
        {
            self.calls += 1;
            self.assert_generation_retained();
            self.inner.allocate_contiguous(count)
        }

        fn return_unpublished_infallible(
            &mut self,
            identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        ) {
            self.assert_generation_retained();
            assert!(
                CAP_TABLES.try_lock().is_some(),
                "rollback must release CapTable first"
            );
            assert!(
                self.registry.try_lock().is_some(),
                "rollback must release backing registry first"
            );
            let owner =
                crate::RES_TABLE.owner_of(ResId::new((identity.physical_start() >> 12) as u32));
            assert!(owner.is_none_or(|actual| actual != self.owner && actual != u32::MAX));
            self.returns += 1;
            self.inner.return_unpublished_infallible(identity);
        }
    }

    impl ObservedRamEntryAllocator<'_> {
        fn assert_generation_retained(&self) {
            let members =
                crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[
                    self.owner
                ])
                .unwrap();
            assert!(matches!(
                crate::sched::config::arm_group_terminal_seal(members),
                Err(crate::sched::config::ConfigTerminalSealErrorV1::ActiveOperationsPending { pid, count })
                    if pid == self.owner && count > 0
            ));
        }
    }

    #[test]
    fn ram_entry_publishes_actual_display_batch_with_authentic_resident_tokens() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _shared_resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        use crate::memory::ram_resource::tests::{Allocator, retire_fixture};
        use crate::memory::ram_resource::{
            RamBackingRegistryV1, RamBackingTransferErrorV1, allocate_unmapped_ram_v1,
            transfer_owned_backing_in_registry,
        };
        let owner = (0x5241 << abi::proc::PID_INDEX_BITS_V1) | 0x0ed4;
        let recipient = owner + 1;
        reset_test_tables(&[owner, recipient]);
        crate::cap::init_secret(&[0x6e; 32]);
        for pid in [owner, recipient] {
            assert!(crate::sched::config::claim_generation(pid));
            assert!(crate::sched::config::publish_generation(pid));
            crate::namespace::assign(pid, abi::namespace::NamespaceConfig::root()).unwrap();
            activate(&mut CAP_TABLES.lock(), pid);
        }
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let base = 0x00b4_0000;
        let mut allocator = ObservedRamEntryAllocator {
            inner: Allocator::at(u64::from(base) << 12),
            registry: &registry,
            owner,
            calls: 0,
            returns: 0,
        };
        let count = 900 + 1024 + 18;
        let epoch = CAP_TABLES.lock().next_publication_epoch;
        // Other fixtures legitimately publish into disjoint tables. Exercise
        // that global-epoch interleaving deterministically; this batch must
        // still receive its own exact contiguous range.
        {
            let mut tables = CAP_TABLES.lock();
            tables.allocate_publication_epoch().unwrap();
            tables.allocate_publication_epoch().unwrap();
        }
        assert_eq!(
            allocate_unmapped_ram_v1(
                &mut allocator,
                &registry,
                owner,
                count,
                abi::syscall::UnmappedRamModeV1::Transferable
            ),
            Ok(ResId::new(base))
        );
        let rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::S
            | crate::cap::Rights::D
            | crate::cap::Rights::T)
            .bits();
        assert_eq!(allocator.calls, 1);
        assert_eq!(allocator.returns, 0);
        {
            let tables = CAP_TABLES.lock();
            let table = tables.table(owner).unwrap();
            let slots: Vec<_> = table.slots.iter().filter(|slot| slot.valid).collect();
            assert_eq!(slots.len(), count);
            let first_epoch = slots[0].publication_epoch;
            assert!(first_epoch >= epoch + 2);
            for (ordinal, slot) in slots.iter().enumerate() {
                let res_id = slot.cap.res_id;
                assert_eq!(res_id, base + ordinal as u32);
                assert_eq!(slot.publication_epoch, first_epoch + ordinal as u64);
            }
            assert!(first_epoch + count as u64 <= tables.next_publication_epoch);
        }
        let mut caps = Vec::new();
        for ordinal in 0..count {
            let resource = ResId::new(base + ordinal as u32);
            let authority = crate::RES_TABLE.authority_snapshot_of(resource).unwrap();
            assert_eq!(authority.meta.owner, owner);
            let resource_pin = crate::RES_TABLE.pin_authority(resource, authority).unwrap();
            let observation = pin_exact_claim_observation(
                owner,
                resource,
                rights,
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
                authority,
            )
            .expect("actual claim observation consumer");
            let cap = observation.capability();
            let actual_rights = cap.rights;
            assert_eq!(actual_rights, rights);
            assert!(crate::cap::verify_with_authority(&cap, authority));
            let mut tampered = cap;
            tampered.rights |= crate::cap::Rights::X.bits();
            assert!(!crate::cap::verify_with_authority(&tampered, authority));
            drop(observation);
            drop(resource_pin);
            assert!(
                crate::RES_TABLE.release(resource, owner).is_err(),
                "backing pin owns physical lifetime"
            );
            caps.push(cap);
        }

        let first = caps[0];
        let resource = ResId::new(first.res_id);
        let authority = crate::RES_TABLE.authority_snapshot_of(resource).unwrap();
        // A delegated resident token still is not RAM ownership. Exercise the
        // real DMA authorizer before and after the backing transfer below.
        delegate_exact_with_publication_custody(
            owner,
            recipient,
            first,
            NamespaceId::root(),
            CapabilityDomain::GENERIC,
            true,
        )
        .unwrap()
        .commit()
        .unwrap();
        assert_eq!(
            crate::iommu::dma::prepare_ram_inputs_for_test(recipient, &[first]).err(),
            Some(crate::iommu::dma::DmaError::NotOwned),
        );
        remove(recipient, resource);
        let transfer = |from, to, cap, observed| {
            transfer_owned_backing_in_registry(
                &registry,
                from,
                to,
                cap,
                observed,
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
        };
        let mut no_transfer = first;
        no_transfer.rights &= !crate::cap::Rights::T.bits();
        no_transfer.mac = crate::cap::make_mac(no_transfer.res_id, no_transfer.rights);
        assert_eq!(
            transfer(owner, recipient, no_transfer, authority),
            Err(RamBackingTransferErrorV1::Permission)
        );
        let mut forged_transfer = no_transfer;
        forged_transfer.rights |= crate::cap::Rights::T.bits();
        assert_eq!(
            transfer(owner, recipient, forged_transfer, authority),
            Err(RamBackingTransferErrorV1::Permission)
        );
        let mut signed_not_resident = first;
        signed_not_resident.rights |= crate::cap::Rights::X.bits();
        signed_not_resident.mac =
            crate::cap::make_mac(signed_not_resident.res_id, signed_not_resident.rights);
        assert_eq!(
            transfer(owner, recipient, signed_not_resident, authority),
            Err(RamBackingTransferErrorV1::Busy)
        );
        assert_eq!(
            transfer(recipient, owner, first, authority),
            Err(RamBackingTransferErrorV1::Permission)
        );
        assert_eq!(
            transfer(owner, recipient + 1, first, authority),
            Err(RamBackingTransferErrorV1::Busy)
        );
        assert!(contains_exact(owner, first));
        assert!(!contains_exact(recipient, first));
        assert_eq!(crate::RES_TABLE.owner_of(resource), Some(owner));
        for cap in &caps {
            let resource = ResId::new(cap.res_id);
            let authority = crate::RES_TABLE.authority_snapshot_of(resource).unwrap();
            assert_eq!(transfer(owner, recipient, *cap, authority), Ok(true));
            assert!(!contains_exact(owner, *cap));
            assert!(contains_exact(recipient, *cap));
            assert_eq!(crate::RES_TABLE.owner_of(resource), Some(recipient));
            assert!(crate::RES_TABLE.release(resource, recipient).is_err());
        }
        assert_eq!(
            transfer(owner, recipient, first, authority),
            Err(RamBackingTransferErrorV1::Busy)
        );
        // This prepares the production DMA reservation only; no host fixture
        // stands in for an IOMMU effect or guest physical-quiescence receipt.
        let dma = crate::iommu::dma::prepare_ram_inputs_for_test(recipient, &caps[count - 18..])
            .expect("transferred contiguous RAM must admit the actual DMA consumer");
        drop(dma);
        for cap in caps {
            remove(recipient, ResId::new(cap.res_id));
        }
        retire_fixture(&registry, &mut allocator.inner, recipient);
        allocator.inner.assert_all_returned();
        reset_test_tables(&[owner, recipient]);
        for pid in [owner, recipient] {
            crate::namespace::clear_pid(pid);
            assert_eq!(
                crate::sched::config::release_generation(pid),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
        }
    }

    #[test]
    fn ram_entry_shared_tokens_delegate_without_transferring_backing_or_minting_dma_ownership() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        use crate::cap::Rights;
        assert_shared_ram_delegation(
            abi::syscall::UnmappedRamModeV1::Shared,
            (Rights::R | Rights::W | Rights::M | Rights::S | Rights::D).bits(),
        );
    }

    #[test]
    fn ram_entry_shared_data_delegates_without_mapping_transfer_or_dma_authority() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        use crate::cap::Rights;
        assert_shared_ram_delegation(
            abi::syscall::UnmappedRamModeV1::SharedData,
            (Rights::R | Rights::W | Rights::S | Rights::D).bits(),
        );
    }

    fn assert_shared_ram_delegation(mode: abi::syscall::UnmappedRamModeV1, rights: u32) {
        let _shared_resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        use crate::memory::ram_resource::tests::{Allocator, retire_fixture};
        use crate::memory::ram_resource::{
            RamBackingRegistryV1, RamBackingTransferErrorV1, allocate_unmapped_ram_v1,
            transfer_owned_backing_in_registry,
        };
        let owner = (0x5244 << abi::proc::PID_INDEX_BITS_V1) | 0x0ed7;
        let recipient = owner + 1;
        reset_test_tables(&[owner, recipient]);
        crate::cap::init_secret(&[0x6e; 32]);
        for pid in [owner, recipient] {
            assert!(crate::sched::config::claim_generation(pid));
            assert!(crate::sched::config::publish_generation(pid));
            crate::namespace::assign(pid, abi::namespace::NamespaceConfig::root()).unwrap();
            activate(&mut CAP_TABLES.lock(), pid);
        }
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = Allocator::at(0x00b4_3000u64 << 12);
        let first = allocate_unmapped_ram_v1(&mut allocator, &registry, owner, 2, mode).unwrap();
        for ordinal in 0..2 {
            let resource = ResId::new(first.0 + ordinal);
            let authority = crate::RES_TABLE.authority_snapshot_of(resource).unwrap();
            let observation = pin_exact_claim_observation(
                owner,
                resource,
                rights,
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
                authority,
            )
            .unwrap();
            let cap = observation.capability();
            assert!(crate::cap::verify_with_authority(&cap, authority));
            drop(observation);
            assert!(
                pin_exact_claim_observation(
                    owner,
                    resource,
                    rights | crate::cap::Rights::T.bits(),
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC,
                    authority
                )
                .is_none()
            );
            assert_eq!(
                transfer_owned_backing_in_registry(
                    &registry,
                    owner,
                    recipient,
                    cap,
                    authority,
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC
                ),
                Err(RamBackingTransferErrorV1::Permission)
            );
            let delegate = |token| {
                let pin = crate::RES_TABLE.pin_authority(resource, authority).unwrap();
                let publication = delegate_exact_with_publication_custody(
                    owner,
                    recipient,
                    token,
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC,
                    true,
                )?;
                Ok::<_, CapTableError>(CapDelegationPublicationCustodyV1::new(publication, pin))
            };
            if mode == abi::syscall::UnmappedRamModeV1::SharedData {
                let mut forged_mapping = cap;
                forged_mapping.rights |= crate::cap::Rights::M.bits();
                assert!(!crate::cap::verify_with_authority(
                    &forged_mapping,
                    authority
                ));
                assert!(delegate(forged_mapping).is_err());
                assert!(
                    pin_exact_claim_observation(
                        owner,
                        resource,
                        forged_mapping.rights,
                        NamespaceId::root(),
                        CapabilityDomain::GENERIC,
                        authority
                    )
                    .is_none()
                );
            }
            let mut forged = cap;
            forged.rights |= crate::cap::Rights::T.bits();
            assert!(!crate::cap::verify_with_authority(&forged, authority));
            assert!(delegate(forged).is_err());
            let map_request = ExactCapabilityMutationRequestV1::resident(
                recipient,
                cap,
                (crate::cap::Rights::R | crate::cap::Rights::W).bits(),
            );
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[map_request]).is_none());
            // Drop before commit rolls back only the recipient's new slot.
            drop(delegate(cap).unwrap());
            assert!(contains_exact(owner, cap));
            assert!(!contains_exact(recipient, cap));
            assert_eq!(
                crate::RES_TABLE.authority_snapshot_of(resource),
                Some(authority)
            );
            delegate(cap).unwrap().commit().unwrap();
            assert!(contains_exact(owner, cap));
            assert!(contains_exact(recipient, cap));
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[map_request]).is_some());
            let mut wrong_mac = map_request;
            wrong_mac.capability.mac ^= 1;
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[wrong_mac]).is_none());
            let wrong_domain = ExactCapabilityMutationRequestV1::scoped(
                recipient,
                cap,
                map_request.required_rights,
                NamespaceId::root(),
                CapabilityDomain::PID,
            );
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[wrong_domain]).is_none());

            assert_eq!(
                crate::RES_TABLE.authority_snapshot_of(resource),
                Some(authority)
            );
            assert_eq!(
                crate::iommu::dma::prepare_ram_inputs_for_test(recipient, &[cap]).err(),
                Some(if mode == abi::syscall::UnmappedRamModeV1::SharedData {
                    crate::iommu::dma::DmaError::InvalidPageCapability
                } else {
                    crate::iommu::dma::DmaError::NotOwned
                })
            );
            assert!(crate::RES_TABLE.release(resource, owner).is_err());
            remove(recipient, resource);
            assert!(ExactCapabilityMutationAuthorityV1::capture(&[map_request]).is_none());
            remove(owner, resource);
        }
        retire_fixture(&registry, &mut allocator, owner);
        allocator.assert_all_returned();
        reset_test_tables(&[owner, recipient]);
        for pid in [owner, recipient] {
            crate::namespace::clear_pid(pid);
            assert_eq!(
                crate::sched::config::release_generation(pid),
                crate::sched::config::GenerationReleaseOutcomeV1::Released
            );
        }
    }

    #[test]
    fn ram_entry_failure_returns_exact_backing_after_guards_and_preserves_foreign_claim() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        // The rollback callback observes global CAP_TABLES. Exclude cross-module
        // DMA/RES fixtures as well as this module's capability fixtures.
        let _shared_resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        use crate::memory::ram_resource::tests::Allocator;
        use crate::memory::ram_resource::{RamBackingRegistryV1, allocate_unmapped_ram_v1};
        let owner = (0x5242 << abi::proc::PID_INDEX_BITS_V1) | 0x0ed5;
        reset_test_tables(&[owner]);
        crate::cap::init_secret(&[0x6e; 32]);
        assert!(crate::sched::config::claim_generation(owner));
        assert!(crate::sched::config::publish_generation(owner));
        crate::namespace::assign(owner, abi::namespace::NamespaceConfig::root()).unwrap();
        activate(&mut CAP_TABLES.lock(), owner);
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let base = 0x00b4_1000;
        for (fail_after_claims, mode) in [
            (true, abi::syscall::UnmappedRamModeV1::Transferable),
            (false, abi::syscall::UnmappedRamModeV1::Transferable),
            (true, abi::syscall::UnmappedRamModeV1::Shared),
            (false, abi::syscall::UnmappedRamModeV1::Shared),
            (true, abi::syscall::UnmappedRamModeV1::SharedData),
            (false, abi::syscall::UnmappedRamModeV1::SharedData),
        ] {
            let conflict = ResId::new(base + 2);
            if fail_after_claims {
                crate::RES_TABLE.claim(conflict, owner + 1).unwrap();
            } else {
                // An exact resident collision makes batch reservation fail
                // after all physical/RES preparations, before any installation.
                CAP_TABLES
                    .lock()
                    .insert(
                        owner,
                        sample_cap(conflict),
                        NamespaceId::root(),
                        CapabilityDomain::GENERIC,
                    )
                    .unwrap();
            }
            let before = raw_cap_table_state(owner);
            let epoch = CAP_TABLES.lock().next_publication_epoch;
            let mut allocator = ObservedRamEntryAllocator {
                inner: Allocator::at(u64::from(base) << 12),
                registry: &registry,
                owner,
                calls: 0,
                returns: 0,
            };
            assert!(allocate_unmapped_ram_v1(&mut allocator, &registry, owner, 5, mode).is_err());
            assert_eq!(allocator.calls, 1);
            assert_eq!(allocator.returns, 5);
            allocator.inner.assert_all_returned();
            assert!(raw_cap_table_state(owner) == before);
            assert_eq!(CAP_TABLES.lock().next_publication_epoch, epoch);
            if fail_after_claims {
                assert_eq!(crate::RES_TABLE.owner_of(conflict), Some(owner + 1));
                crate::RES_TABLE.release(conflict, owner + 1).unwrap();
            } else {
                remove(owner, conflict);
            }
        }
        reset_test_tables(&[owner]);
        crate::namespace::clear_pid(owner);
        assert_eq!(
            crate::sched::config::release_generation(owner),
            crate::sched::config::GenerationReleaseOutcomeV1::Released
        );
    }

    #[test]
    fn ram_entry_invalid_count_and_missing_runtime_never_allocate() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        use crate::memory::ram_resource::tests::Allocator;
        use crate::memory::ram_resource::{RamBackingRegistryV1, allocate_unmapped_ram_v1};
        let owner = (0x5243 << abi::proc::PID_INDEX_BITS_V1) | 0x0ed6;
        let registry = Mutex::new(RamBackingRegistryV1::new());
        let mut allocator = ObservedRamEntryAllocator {
            inner: Allocator::at(0x00b4_2000u64 << 12),
            registry: &registry,
            owner,
            calls: 0,
            returns: 0,
        };
        for mode in [
            abi::syscall::UnmappedRamModeV1::Transferable,
            abi::syscall::UnmappedRamModeV1::Shared,
            abi::syscall::UnmappedRamModeV1::SharedData,
        ] {
            for count in [0, 4097, usize::MAX, 1] {
                assert!(
                    allocate_unmapped_ram_v1(&mut allocator, &registry, owner, count, mode)
                        .is_err()
                );
            }
        }
        assert_eq!(allocator.calls, 0);
        assert_eq!(allocator.returns, 0);
        allocator.inner.assert_all_returned();
    }

    fn assert_ram_table_unchanged(actual: &CapTable, expected: &CapTable) {
        let CapTable {
            slots,
            owner_pid,
            phase,
            protected_endpoint_slot_count,
            cohort_root,
            cohort_root_generation,
            cohort_pair_peer_pid,
            cohort_pair_ordinal,
        } = actual;
        assert!(*slots == expected.slots);
        assert_eq!(*owner_pid, expected.owner_pid);
        assert_eq!(*phase, expected.phase);
        assert_eq!(
            *protected_endpoint_slot_count,
            expected.protected_endpoint_slot_count
        );
        assert_eq!(*cohort_root, expected.cohort_root);
        assert_eq!(*cohort_root_generation, expected.cohort_root_generation);
        assert_eq!(*cohort_pair_peer_pid, expected.cohort_pair_peer_pid);
        assert_eq!(*cohort_pair_ordinal, expected.cohort_pair_ordinal);
    }

    #[test]
    fn ram_batch_rejection_preserves_existing_slots_and_publication_epoch() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        let pid = 0x474b;
        reset_test_tables(&[pid]);
        let mut tables = CAP_TABLES.lock();
        activate(&mut tables, pid);
        let existing = sample_cap(ResId::make(0, 0x00ac_1000));
        tables
            .insert(
                pid,
                existing,
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
            .unwrap();
        let before = tables.tables[pid_index(pid)].clone();
        let epoch = tables.next_publication_epoch;
        drop(tables);
        let cap = |res_id| Capability {
            res_id,
            rights: crate::cap::Rights::R.bits(),
            mac: 7,
        };
        for input in [
            Vec::new(),
            alloc::vec![cap(0)],
            alloc::vec![cap(0x1000_0000)],
            alloc::vec![cap(0x0fff_ffff), cap(0x1000_0000)],
            alloc::vec![cap(0x00ad_1000), cap(0x00ad_1000)],
            alloc::vec![cap(0x00ad_1000), cap(0x00ad_1002)],
            alloc::vec![cap(0x00ad_1001), cap(0x00ad_1000)],
            alloc::vec![cap(existing.res_id)],
            (0..abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 as u32 + 1)
                .map(|i| cap(0x00ad_1000 + i))
                .collect(),
        ] {
            assert!(
                reserve_hidden_ram_batch_with_guard(
                    CAP_TABLES.lock(),
                    pid,
                    &input,
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC,
                )
                .is_err()
            );
            let tables = CAP_TABLES.lock();
            assert_ram_table_unchanged(&tables.tables[pid_index(pid)], &before);
            assert_eq!(tables.next_publication_epoch, epoch);
        }
        {
            let mut tables = CAP_TABLES.lock();
            tables.next_publication_epoch = u64::MAX - 1;
        }
        assert!(
            reserve_hidden_ram_batch_with_guard(
                CAP_TABLES.lock(),
                pid,
                &[cap(0x00ad_1000), cap(0x00ad_1001)],
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
            .is_err()
        );
        {
            let mut tables = CAP_TABLES.lock();
            assert_ram_table_unchanged(&tables.tables[pid_index(pid)], &before);
            assert_eq!(tables.next_publication_epoch, u64::MAX - 1);
            tables.next_publication_epoch = epoch;
        }
        reset_test_tables(&[pid]);
    }

    #[test]
    fn ram_capacity_keeps_control_headroom_and_accepts_actual_display_page_count() {
        // Capacity-only fixture: both actual SpawnV2 rings plus the 900
        // framebuffer (1280x720x4 bytes), 1024 surface and 18 DMA queue pages.
        // A ring alone needs 4097 pages; a DMA-only fixture missed this caller.
        // These local table tokens are not authenticated runtime evidence.
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4741;
        reset_test_tables(&[pid]);
        let mut tables = CAP_TABLES.lock();
        activate(&mut tables, pid);
        for index in 0..MAX_CAPS_PER_PROC {
            let cap = Capability {
                res_id: ResId::make(6, 0x1000 + index as u32).0,
                rights: crate::cap::Rights::D.bits(),
                mac: index as u64,
            };
            tables
                .insert(pid, cap, NamespaceId::root(), CapabilityDomain::GENERIC)
                .expect("existing control capacity");
        }
        let spawn_ring_pages = (core::mem::size_of::<abi::spawn::SpawnRingHeaderV2>()
            + abi::spawn::SPAWN_RING_ENTRY_STRIDE_V2
                * abi::spawn::SPAWN_RING_ENTRY_COUNT_V2 as usize)
            .div_ceil(4096);
        assert_eq!(spawn_ring_pages, 4097);
        let pages = 2 * spawn_ring_pages + 900 + 1024 + 18;
        for index in 0..pages {
            let cap = Capability {
                res_id: ResId::make(0, 0x10000 + index as u32).0,
                rights: (crate::cap::Rights::R
                    | crate::cap::Rights::W
                    | crate::cap::Rights::M
                    | crate::cap::Rights::D)
                    .bits(),
                mac: 0x10000 + index as u64,
            };
            tables
                .insert(pid, cap, NamespaceId::root(), CapabilityDomain::GENERIC)
                .expect("RAM storage must not consume the fixed control budget");
            assert_eq!(tables.get(pid, cap.res_id).unwrap().cap, cap);
        }
        assert_eq!(tables.snapshot(pid, &mut []), MAX_CAPS_PER_PROC + pages);
        let (snapshot, total) = tables.snapshot_owned_v1(pid, usize::MAX).unwrap();
        assert_eq!(snapshot.len(), MAX_CAPS_PER_PROC + pages);
        assert_eq!(total, snapshot.len());
        let last_resource = snapshot.last().unwrap().cap.res_id;
        assert_eq!(last_resource, ResId::make(0, 0x10000 + pages as u32 - 1).0);
        let extra_control = Capability {
            res_id: ResId::make(6, 0x2000).0,
            rights: crate::cap::Rights::D.bits(),
            mac: 0,
        };
        assert!(
            tables
                .insert(
                    pid,
                    extra_control,
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC
                )
                .is_err()
        );
        drop(tables);
        reset_test_tables(&[pid]);
    }

    #[test]
    fn a_full_table_refuses_an_insert_without_changing_anything_and_reuses_holes() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4742;
        reset_test_tables(&[pid]);
        let mut tables = CAP_TABLES.lock();
        activate(&mut tables, pid);
        let cap_at = |index: usize| Capability {
            res_id: ResId::make(0, 0x20000 + index as u32).0,
            rights: crate::cap::Rights::R.bits(),
            mac: index as u64,
        };
        for index in 0..slot_storage::MAX_RAM_CAPS_PER_PROC_V1 {
            tables
                .insert(
                    pid,
                    cap_at(index),
                    NamespaceId::root(),
                    CapabilityDomain::GENERIC,
                )
                .unwrap();
        }
        let before = tables.next_publication_epoch;
        let slots_before = tables.tables[pid_index(pid)].slots.clone();
        let extra = cap_at(slot_storage::MAX_RAM_CAPS_PER_PROC_V1);
        assert!(
            tables
                .insert(pid, extra, NamespaceId::root(), CapabilityDomain::GENERIC)
                .is_err()
        );
        assert!(tables.tables[pid_index(pid)].slots == slots_before);
        assert_eq!(tables.next_publication_epoch, before);
        assert_eq!(
            tables.tables[pid_index(pid)].slots.len(),
            MAX_RESIDENT_CAPS_PER_PROC_V1
        );
        tables.remove(pid, cap_at(17).res_id);
        tables
            .insert(pid, extra, NamespaceId::root(), CapabilityDomain::GENERIC)
            .unwrap();
        assert_eq!(tables.get(pid, extra.res_id).unwrap().cap, extra);
        tables.tables[pid_index(pid)].clear_publications_for_terminal_commit();
        assert_eq!(tables.tables[pid_index(pid)].slots.len(), MAX_CAPS_PER_PROC);
        assert_eq!(tables.tables[pid_index(pid)].owner_pid, 0);
        drop(tables);
        reset_test_tables(&[pid]);
    }

    #[test]
    fn ram_capacity_transfer_drop_restores_storage_and_commit_moves_exact_owner() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        static RESOURCES: crate::cap::res_table::ResTable<8> =
            crate::cap::res_table::ResTable::new();
        let from = 0x4744;
        let to = 0x4745;
        reset_test_tables(&[from, to]);
        let res = ResId::make(0, 0x30002);
        RESOURCES.claim(res, from).unwrap();
        let cap = sample_cap(res);
        let authority = RESOURCES.authority_snapshot_of(res).unwrap();
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, from);
            activate(&mut tables, to);
            tables
                .insert(from, cap, NamespaceId::root(), CapabilityDomain::GENERIC)
                .unwrap();
        }
        let transaction = prepare_exact_transfer_with_guard(
            CAP_TABLES.lock(),
            from,
            to,
            cap,
            NamespaceId::root(),
            CapabilityDomain::GENERIC,
            authority,
        )
        .unwrap();
        assert!(CAP_TABLES.try_lock().is_none());
        drop(transaction);
        {
            let tables = CAP_TABLES.lock();
            assert_eq!(tables.get(from, cap.res_id).unwrap().cap, cap);
            assert!(tables.get(to, cap.res_id).is_none());
            assert_eq!(tables.tables[pid_index(to)].slots.len(), MAX_CAPS_PER_PROC);
        }
        assert_eq!(RESOURCES.owner_of(res), Some(from));
        let resource = RESOURCES
            .reserve_authority_transfer(res, authority, to)
            .unwrap();
        let transaction = prepare_exact_transfer_with_guard(
            CAP_TABLES.lock(),
            from,
            to,
            cap,
            NamespaceId::new(9),
            CapabilityDomain::FS,
            authority,
        )
        .unwrap();
        drop(transaction.commit_with_resource_transfer(resource));
        assert_eq!(RESOURCES.owner_of(res), Some(to));
        {
            let tables = CAP_TABLES.lock();
            assert!(tables.get(from, cap.res_id).is_none());
            let slot = tables.get(to, cap.res_id).unwrap();
            assert_eq!(slot.cap, cap);
            assert_eq!(slot.namespace, NamespaceId::new(9));
        }
        RESOURCES
            .reserve_authority(res, RESOURCES.authority_snapshot_of(res).unwrap())
            .unwrap()
            .commit_release();
        reset_test_tables(&[from, to]);
    }

    #[test]
    fn ram_capacity_stale_publication_cannot_remove_republished_identical_token() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4746;
        reset_test_tables(&[pid]);
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, pid);
        }
        let cap = sample_cap(ResId::make(0, 0x30003));
        let first = prepare_publication_with_guard(
            CAP_TABLES.lock(),
            pid,
            cap,
            NamespaceId::root(),
            CapabilityDomain::GENERIC,
            true,
        )
        .unwrap();
        let old_epoch = first.identity().publication_epoch;
        let second = prepare_publication_with_guard(
            CAP_TABLES.lock(),
            pid,
            cap,
            NamespaceId::root(),
            CapabilityDomain::GENERIC,
            false,
        )
        .unwrap();
        let new_epoch = second.identity().publication_epoch;
        assert_ne!(old_epoch, new_epoch);
        second.commit().unwrap();
        drop(first);
        let tables = CAP_TABLES.lock();
        let slot = tables.get(pid, cap.res_id).unwrap();
        assert_eq!(slot.cap, cap);
        assert_eq!(slot.publication_epoch, new_epoch);
        drop(tables);
        reset_test_tables(&[pid]);
    }

    #[test]
    fn ram_capacity_inheritance_and_query_include_ram_after_the_control_prefix() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let from = 0x4747;
        let to = 0x4748;
        reset_test_tables(&[from, to]);
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, from);
            activate(&mut tables, to);
            for index in 0..160u32 {
                let cap = Capability {
                    res_id: ResId::make(0, 0x40000 + index).0,
                    rights: if index == 159 {
                        crate::cap::Rights::R.bits()
                    } else {
                        crate::cap::Rights::D.bits()
                    },
                    mac: u64::from(index),
                };
                tables
                    .insert(from, cap, NamespaceId::new(3), CapabilityDomain::FS)
                    .unwrap();
            }
            assert_eq!(tables.inherit_delegable(from, to), 159);
        }
        let (short, total) = CAP_TABLES.lock().snapshot_owned_v1(to, 3).unwrap();
        assert_eq!(short.len(), 3);
        assert_eq!(total, 159);
        let (all, total) = CAP_TABLES.lock().snapshot_owned_v1(to, usize::MAX).unwrap();
        assert_eq!(all.len(), total);
        assert_eq!(total, 159);
        let last_res_id = all.last().unwrap().cap.res_id;
        assert_eq!(last_res_id, ResId::make(0, 0x40000 + 158).0);
        let stale_pid = to + (1 << abi::proc::PID_INDEX_BITS_V1);
        let (stale, total) = CAP_TABLES
            .lock()
            .snapshot_owned_v1(stale_pid, usize::MAX)
            .unwrap();
        assert!(stale.is_empty());
        assert_eq!(total, 0);
        reset_test_tables(&[from, to]);
    }

    #[test]
    fn ram_capacity_cohort_projection_rejects_non_ram_hidden_in_ram_storage() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let entries = cohort_pair_preflight_fixture();
        let identities = entries.map(|entry| entry.identity);
        let pids = identities.map(|identity| identity.full_pid());
        reset_test_tables(&pids);
        let mut guard = CAP_TABLES.lock();
        for entry in entries {
            guard.tables[entry.table_index] = entry.table.into_empty_ram_table_for_test();
        }
        let table = &mut guard.tables[pid_index(pids[1])];
        let cap = sample_cap(ResId::make(0, 0x70000));
        let prepared = table.slots.prepare(cap.res_id, true).unwrap();
        let index = table.publish_prepared(
            prepared,
            cap,
            NamespaceId::root(),
            CapabilityDomain::GENERIC,
            1,
        );
        assert!(cap_table_cohort_pair_projection_v1(&guard, identities).is_some());
        // Explicit negative fixture: model corrupted storage, not a public grant.
        guard.tables[pid_index(pids[1])].slots[index].cap.res_id = ResId::make(6, 1).0;
        assert!(cap_table_cohort_pair_projection_v1(&guard, identities).is_none());
        drop(guard);
        reset_test_tables(&pids);
    }

    pub(super) fn reset_test_tables(pids: &[u32]) {
        let mut guard = CAP_TABLES.lock();
        for pid in pids.iter().copied() {
            let table = &mut guard.tables[pid_index(pid)];
            table.clear();
            table.owner_pid = 0;
            table.phase = CAP_TABLE_FREE;
        }
    }

    #[test]
    fn ordinary_terminal_reservation_survives_scheduler_closure_and_aborts_exactly() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = (0x6b17 << abi::proc::PID_INDEX_BITS_V1) | 0x0e97;
        reset_test_tables(&[pid]);
        assert!(crate::sched::config::claim_generation(pid));
        assert!(crate::sched::config::publish_generation(pid));
        let owner = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).unwrap();
        assert!(owner.publish_initial_image_exact(pid).is_ok());
        let members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
                .unwrap();

        // Reproduce the old ordering: a closed scheduler must not grant a new
        // public capability-table terminal reservation.
        let mut scheduler = crate::sched::config::arm_group_terminal_seal(members).unwrap();
        assert!(prepare_generation_terminal(members).is_err());
        scheduler.abort_in_place();
        drop(scheduler);

        // The production ordering reserves while published, then holds that
        // exact owner across scheduler closure without reopening admission.
        let cap_seal = prepare_generation_terminal(members).unwrap();
        let mut scheduler = crate::sched::config::arm_group_terminal_seal(members).unwrap();
        assert!(prepare_generation_terminal(members).is_err());
        cap_seal.arm_terminal_commit().abort();
        assert_eq!(raw_cap_table_state(pid).1, CAP_TABLE_ACTIVE);
        scheduler.abort_in_place();
        drop(scheduler);
        assert!(runtime_generation_is_published_exact(pid));
        // Dropping an unarmed reservation also rolls back a later preflight
        // rejection. Neither failure may strand the capability generation.
        drop(prepare_generation_terminal(members).unwrap());
        assert_eq!(raw_cap_table_state(pid).1, CAP_TABLE_ACTIVE);
        reset_test_tables(&[pid]);
        assert_eq!(
            crate::sched::config::release_generation(pid),
            crate::sched::config::GenerationReleaseOutcomeV1::Released
        );
    }

    fn raw_cap_table_state(pid: u32) -> (u32, u8, u8, u64, u64, u32, u8, CapSlotStorageV1) {
        let guard = CAP_TABLES.lock();
        let table = guard.tables[pid_index(pid)].clone();
        (
            table.owner_pid,
            table.phase,
            table.protected_endpoint_slot_count,
            table.cohort_root,
            table.cohort_root_generation,
            table.cohort_pair_peer_pid,
            table.cohort_pair_ordinal,
            table.slots,
        )
    }

    #[test]
    fn atomic_unpublished_generation_pair_claim_marks_pair_rejects_scalar_and_drop_rolls_back() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x6b01 << abi::proc::PID_INDEX_BITS_V1) | 0x0f91,
            (0x6b02 << abi::proc::PID_INDEX_BITS_V1) | 0x0f92,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x91_0000,
                53,
                u64::from(pids[0]),
            )
            .expect("valid first atomic CapTable claim identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x92_0000,
                55,
                u64::from(pids[1]),
            )
            .expect("valid second atomic CapTable claim identity"),
        ];
        reset_test_tables(&pids);

        let owner = claim_unpublished_generation_owner_pair_exact(identities)
            .expect("atomically claim both exact-free CapTable generations");
        assert!(owner.resident_exact());
        {
            let guard = CAP_TABLES.lock();
            for ordinal in CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1 {
                let table = guard.tables[pid_index(pids[ordinal])].clone();
                assert_eq!(table.owner_pid, pids[ordinal]);
                assert_eq!(table.phase, CAP_TABLE_RESERVED);
                assert_eq!(table.protected_endpoint_slot_count, 0);
                assert_eq!(table.cohort_root, 0);
                assert_eq!(table.cohort_root_generation, 0);
                assert_eq!(
                    table.cohort_pair_peer_pid,
                    pids[1usize.wrapping_sub(ordinal)],
                );
                assert_eq!(table.cohort_pair_ordinal, ordinal as u8);
                assert!(table.slots.iter().all(|slot| *slot == CapSlot::vacant()));
            }
        }
        let pair_claimed = [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])];
        for ordinal in CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1 {
            assert!(!generation_claim_is_exact(pids[ordinal]));
            assert!(bind_cohort_generation_claim_exact(identities[ordinal]).is_none());
            assert!(!publish_generation(pids[ordinal]));
            assert!(!rollback_generation_claim(pids[ordinal]));
        }
        assert!(
            [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])] == pair_claimed,
            "scalar bind/publish/rollback changed a pre-bind pair claim",
        );
        drop(owner);

        for pid in pids {
            let state = raw_cap_table_state(pid);
            assert_eq!(state.0, 0);
            assert_eq!(state.1, CAP_TABLE_FREE);
            assert_eq!(state.2, 0);
            assert_eq!(state.3, 0);
            assert_eq!(state.4, 0);
            assert_eq!(state.5, 0);
            assert_eq!(state.6, CAP_TABLE_COHORT_PAIR_ORDINAL_NONE_V1);
            assert!(state.7.iter().all(|slot| *slot == CapSlot::vacant()));
        }
    }

    #[test]
    fn atomic_unpublished_generation_pair_claim_borrow_rejects_identity_swap() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x6b08 << abi::proc::PID_INDEX_BITS_V1) | 0x0f97,
            (0x6b09 << abi::proc::PID_INDEX_BITS_V1) | 0x0f98,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x97_0000,
                67,
                u64::from(pids[0]),
            )
            .expect("valid first pair-borrow identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x98_0000,
                69,
                u64::from(pids[1]),
            )
            .expect("valid second pair-borrow identity"),
        ];
        reset_test_tables(&pids);
        let owner = claim_unpublished_generation_owner_pair_exact(identities)
            .expect("claim pair-borrow CapTable generations");

        assert!(
            bind_unpublished_generation_claim_pair_exact(&owner, [identities[1], identities[0]],)
                .is_err(),
            "identity swap projected borrowed pair bindings",
        );
        assert!(owner.resident_exact());
        let bindings = bind_unpublished_generation_claim_pair_exact(&owner, identities)
            .expect("borrow pair bindings in canonical ordinal order");
        assert!(
            bindings
                .iter()
                .all(CapTableUnpublishedGenerationBindingV1::remains_exact_unpublished)
        );
        assert_eq!(bindings.map(|binding| binding.identity()), identities);
        drop(owner);

        for pid in pids {
            assert_eq!(raw_cap_table_state(pid).0, 0);
            assert_eq!(raw_cap_table_state(pid).1, CAP_TABLE_FREE);
        }
    }

    #[test]
    fn unpublished_pair_bindings_prepare_hidden_eventtx_before_scheduler_claims() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x6b0c << abi::proc::PID_INDEX_BITS_V1) | 0x0f9b,
            (0x6b0d << abi::proc::PID_INDEX_BITS_V1) | 0x0f9c,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x9b_0000,
                75,
                u64::from(pids[0]),
            )
            .expect("valid first pre-scheduler EventTx identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x9c_0000,
                77,
                u64::from(pids[1]),
            )
            .expect("valid second pre-scheduler EventTx identity"),
        ];
        reset_test_tables(&pids);
        assert!(
            pids.iter()
                .all(|pid| !crate::sched::config::generation_claim_is_exact(*pid)),
            "fixture unexpectedly owns scheduler generation claims",
        );

        let owner = claim_unpublished_generation_owner_pair_exact(identities)
            .expect("claim exact pair CapTable generations");
        let [producer, consumer] = bind_unpublished_generation_claim_pair_exact(&owner, identities)
            .expect("borrow exact unpublished pair bindings");
        crate::cap::init_secret(&[0x6b; 32]);
        let creation =
            crate::event::tx::prepare_protected_endpoint_event(&producer, &consumer, 1, 1)
                .expect("prepare hidden EventTx from unpublished pair authority");
        let event_id = creation.event_id();
        assert_eq!(creation.source_pid(), pids[0]);
        assert_eq!(creation.owner_pid(), pids[1]);
        assert_eq!(creation.target_pid(), pids[1]);
        let hidden = creation.commit_hidden_infallible();
        assert!(hidden.resident_exact());
        assert_eq!(crate::event::tx::lookup_owner_target(event_id), None);
        assert_eq!(
            crate::event::tx::signal_event(event_id),
            Err(crate::event::tx::EventTxError::NotFound),
        );
        assert_eq!(crate::event::tx::query_stats(event_id).active_events, 0);
        drop(hidden);
        assert_eq!(crate::event::tx::lookup_owner_target(event_id), None);

        let other_pid = (0x6b0e << abi::proc::PID_INDEX_BITS_V1) | 0x0f9d;
        reset_test_tables(&[other_pid]);
        let other_owner =
            CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(other_pid).unwrap();
        let other_identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                other_pid,
                0x9d_0000,
                79,
                u64::from(other_pid),
            )
            .unwrap();
        let other = bind_unpublished_generation_claim_exact(&other_owner, other_identity).unwrap();
        for (signaller, receiver) in [(&producer, &other), (&other, &consumer)] {
            assert!(matches!(
                crate::event::tx::prepare_protected_endpoint_event(signaller, receiver, 1, 1),
                Err(crate::event::tx::EventTxError::Perm)
            ));
        }
        drop(other);
        drop(other_owner);
        drop(owner);

        for pid in pids {
            assert_eq!(raw_cap_table_state(pid).0, 0);
            assert_eq!(raw_cap_table_state(pid).1, CAP_TABLE_FREE);
        }
    }

    #[test]
    fn atomic_unpublished_generation_pair_claim_rejects_every_second_target_drift_mutation_zero() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x6b03 << abi::proc::PID_INDEX_BITS_V1) | 0x0f93,
            (0x6b04 << abi::proc::PID_INDEX_BITS_V1) | 0x0f94,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x93_0000,
                57,
                u64::from(pids[0]),
            )
            .expect("valid first drift-corpus identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x94_0000,
                59,
                u64::from(pids[1]),
            )
            .expect("valid second drift-corpus identity"),
        ];

        for drift in 0..9 {
            reset_test_tables(&pids);
            {
                let mut guard = CAP_TABLES.lock();
                let second = &mut guard.tables[pid_index(pids[1])];
                match drift {
                    0 => second.owner_pid = pids[1],
                    1 => second.phase = CAP_TABLE_RESERVED,
                    2 => second.protected_endpoint_slot_count = 1,
                    3 => second.cohort_root = identities[1].root(),
                    4 => second.cohort_root_generation = identities[1].root_generation(),
                    5 => second.cohort_pair_peer_pid = pids[0],
                    6 => second.cohort_pair_ordinal = 1,
                    7 => second.slots[0].publication_epoch = 1,
                    8 => second.slots[0].valid = true,
                    _ => unreachable!(),
                }
            }
            let before = [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])];
            assert!(
                claim_unpublished_generation_owner_pair_exact(identities).is_none(),
                "second target drift {drift} was admitted",
            );
            assert!(
                [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])] == before,
                "second target drift {drift} changed either CapTable",
            );
        }
        reset_test_tables(&pids);
    }

    #[test]
    fn atomic_unpublished_generation_pair_claim_rejects_duplicate_pid_slot_or_root_mutation_zero() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let first_pid = (0x6b05 << abi::proc::PID_INDEX_BITS_V1) | 0x0f95;
        let second_pid = (0x6b06 << abi::proc::PID_INDEX_BITS_V1) | 0x0f96;
        let same_slot_pid = (0x6b07 << abi::proc::PID_INDEX_BITS_V1) | 0x0f95;
        let identity = |pid, root, root_generation| {
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                root,
                root_generation,
                u64::from(pid),
            )
            .expect("valid atomic pair rejection identity")
        };
        let first = identity(first_pid, 0x95_0000, 61);
        let duplicate_pid = [first, first];
        let duplicate_slot = [first, identity(same_slot_pid, 0x96_0000, 63)];
        let duplicate_root = [first, identity(second_pid, first.root(), 65)];

        for (label, identities, pids) in [
            ("pid", duplicate_pid, [first_pid, first_pid]),
            ("slot", duplicate_slot, [first_pid, same_slot_pid]),
            ("root", duplicate_root, [first_pid, second_pid]),
        ] {
            reset_test_tables(&pids);
            let before = [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])];
            assert!(
                claim_unpublished_generation_owner_pair_exact(identities).is_none(),
                "duplicate {label} was admitted",
            );
            assert!(
                [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])] == before,
                "duplicate {label} rejection changed a CapTable",
            );
        }
        reset_test_tables(&[first_pid, second_pid, same_slot_pid]);
    }

    #[test]
    fn initial_image_claim_borrows_once_and_rejections_preserve_rollback() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = (0x6a21 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa1;
        let stale_pid = (0x6a20 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa1;
        let identity_for = |owner_pid| {
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                owner_pid,
                0x91_0000,
                41,
                u64::from(owner_pid),
            )
            .unwrap()
        };
        reset_test_tables(&[pid]);
        let empty = raw_cap_table_state(pid);
        let mut owner = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).unwrap();
        let reserved = raw_cap_table_state(pid);
        assert!(
            owner
                .bind_initial_image_once_exact(identity_for(stale_pid))
                .is_err()
        );
        assert!(!owner.initial_image_binding_issued);
        assert!(raw_cap_table_state(pid) == reserved);
        let binding = owner
            .bind_initial_image_once_exact(identity_for(pid))
            .unwrap();
        assert_eq!(binding.identity(), identity_for(pid));
        assert!(binding.remains_exact_unpublished());
        assert!(!binding.remains_exact_unpublished_pair_with(&binding));
        drop(binding);
        assert!(
            owner
                .bind_initial_image_once_exact(identity_for(pid))
                .is_err()
        );
        assert!(owner.resident_exact());
        assert!(raw_cap_table_state(pid) == reserved);
        drop(owner);
        assert!(raw_cap_table_state(pid) == empty);
    }

    #[test]
    fn initial_export_actual_projection_hidden_drop_restores_slots_and_resources() {
        let _registry_serial =
            crate::protected_endpoint::EXECUTION_LIFECYCLE_BINDING_TEST_LOCK.lock();
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        crate::cap::init_secret(&[0x62; 32]);
        let pid = (0x6a34 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa8;
        let creator = (0x6a34 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa9;
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x96_0000,
                46,
                u64::from(pid),
            )
            .unwrap();
        reset_test_tables(&[pid]);
        let empty = raw_cap_table_state(pid);
        let mut claim = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).unwrap();
        let binding = claim.bind_initial_image_once_exact(identity).unwrap();
        let abort_resource = ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, pid);
        let abort_claim = crate::RES_TABLE
            .claim_with_publication_custody(abort_resource, creator)
            .unwrap();
        let before = raw_cap_table_state(pid);
        let projection = crate::protected_endpoint::initial_export::InitialImageExportProjectionReservationV1::prepare(
            &binding, creator, &abort_claim,
        ).unwrap();
        assert_eq!(projection.generation_identity(), identity);
        assert_eq!(projection.object_kind(), 3);
        let projection_cap = projection.capability();
        let projection_resource = ResId::new(projection_cap.res_id);
        let events = crate::event::tx::initial_image_pair::prepare_initial_image_local_event_pair(
            &binding,
            [abi::initial_image_export::InitialImageExportEventRequestV1 { rate: 2, burst: 3 }; 2],
        )
        .unwrap();
        let event_caps = events.projections_exact().unwrap().map(|event| event.0);
        let owner = initial_export::reserve_initial_image_export_caps_exact(
            &binding,
            &projection,
            &events,
            NamespaceId::root(),
        )
        .unwrap()
        .commit_hidden_infallible();
        assert_eq!(
            owner.capabilities(),
            [projection_cap, event_caps[0], event_caps[1]]
        );
        let events = events.materialize_hidden_infallible();
        let projection = projection.materialize_hidden_infallible();
        assert!(owner.resident_exact(identity));
        assert!(events.resident_exact(identity));
        assert!(generation_claim_is_exact(pid));
        for cap in owner.capabilities() {
            let authority = crate::RES_TABLE
                .authority_snapshot_of(ResId::new(cap.res_id))
                .unwrap();
            assert_eq!(authority.meta.owner, pid);
            assert!(crate::cap::verify_with_authority(&cap, authority));
        }
        // Use the real retained owners' reverse hidden cleanup; no forged
        // projection, fake retirement permit, or published target is involved.
        drop(owner);
        assert!(raw_cap_table_state(pid) == before);
        drop(events);
        drop(projection);
        for cap in [projection_cap, event_caps[0], event_caps[1]] {
            assert_eq!(crate::RES_TABLE.owner_of(ResId::new(cap.res_id)), Some(0));
        }
        // Registry capacity is returned, but the shared type-0x08 identity
        // allocator must not reuse the discarded projection's resource.
        let replacement = crate::protected_endpoint::initial_export::InitialImageExportProjectionReservationV1::prepare(
            &binding, creator, &abort_claim,
        ).unwrap();
        assert_ne!(
            ResId::new(replacement.capability().res_id),
            projection_resource
        );
        drop(replacement);
        drop(binding);
        drop(claim);
        drop(abort_claim);
        assert!(raw_cap_table_state(pid) == empty);
        assert_eq!(crate::RES_TABLE.owner_of(abort_resource), Some(0));
    }

    #[test]
    fn initial_export_three_cap_failure_corpus_changes_no_slot_or_epoch() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        crate::cap::init_secret(&[0x62; 32]);
        let pid = (0x6a32 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa6;
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x94_0000,
                44,
                u64::from(pid),
            )
            .unwrap();
        reset_test_tables(&[pid]);
        let mut claim = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).unwrap();
        let binding = claim.bind_initial_image_once_exact(identity).unwrap();
        let events = crate::event::tx::initial_image_pair::prepare_initial_image_local_event_pair(
            &binding,
            [abi::initial_image_export::InitialImageExportEventRequestV1 { rate: 2, burst: 3 }; 2],
        )
        .unwrap();
        let resource = ResId::make(
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            0x06fa_6101,
        );
        let projection_claim = crate::RES_TABLE
            .claim_with_publication_custody(resource, pid)
            .unwrap();
        let projection = Capability {
            res_id: resource.0,
            rights: crate::cap::Rights::R.bits(),
            mac: crate::cap::make_mac(resource.0, crate::cap::Rights::R.bits()),
        };
        for mutation in 0..8 {
            let mut cap = projection;
            let mut namespace = NamespaceId::root();
            let (saved, saved_epoch) = {
                let guard = CAP_TABLES.lock();
                (
                    guard.tables[pid_index(pid)].clone(),
                    guard.next_publication_epoch,
                )
            };
            match mutation {
                0 => cap.mac ^= 1,
                1 => cap.rights |= crate::cap::Rights::W.bits(),
                2 => cap.res_id ^= 1,
                3 => namespace = NamespaceId::unbound(),
                4 => CAP_TABLES.lock().next_publication_epoch = u64::MAX - 1,
                5 => {
                    let mut guard = CAP_TABLES.lock();
                    let table = &mut guard.tables[pid_index(pid)];
                    for index in 0..(MAX_CAPS_PER_PROC - 2) {
                        table.slots[index] = CapSlot {
                            cap: Capability {
                                res_id: ResId::make(3, 0x4000 + index as u32).0,
                                rights: crate::cap::Rights::R.bits(),
                                mac: 0,
                            },
                            namespace: NamespaceId::root(),
                            domain: CapabilityDomain::PID,
                            publication_epoch: 1,
                            valid: true,
                        };
                    }
                }
                6 => {
                    CAP_TABLES.lock().tables[pid_index(pid)].slots[0] = CapSlot {
                        cap: events.projections_exact().unwrap()[1].0,
                        namespace: NamespaceId::root(),
                        domain: CapabilityDomain::PID,
                        publication_epoch: 1,
                        valid: true,
                    }
                }
                _ => CAP_TABLES.lock().tables[pid_index(pid)].phase = CAP_TABLE_ACTIVE,
            }
            let before = raw_cap_table_state(pid);
            let before_epoch = CAP_TABLES.lock().next_publication_epoch;
            let rejected = initial_export::reserve_from_claims_exact(
                &binding,
                cap,
                &projection_claim,
                &events,
                namespace,
            )
            .is_err();
            let unchanged = raw_cap_table_state(pid) == before
                && CAP_TABLES.lock().next_publication_epoch == before_epoch;
            {
                let mut guard = CAP_TABLES.lock();
                guard.tables[pid_index(pid)] = saved;
                guard.next_publication_epoch = saved_epoch;
            }
            assert!(
                unchanged,
                "failed reservation changed slots or epoch for mutation {mutation}"
            );
            assert!(
                rejected,
                "initial export malformed input or late capacity failure {mutation}"
            );
        }
        drop(events);
        drop(projection_claim);
        drop(binding);
        drop(claim);
        assert_eq!(crate::RES_TABLE.owner_of(resource), Some(0));
    }

    #[test]
    fn initial_export_cap_publication_retains_exact_three_slots_and_terminal_shape() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        crate::cap::init_secret(&[0x62; 32]);
        let pid = (0x6a33 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa7;
        let identity_for = |pid, root_generation| {
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x95_0000,
                root_generation,
                u64::from(pid),
            )
            .unwrap()
        };
        let identity = identity_for(pid, 45);
        reset_test_tables(&[pid]);
        let mut claim = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).unwrap();
        let binding = claim.bind_initial_image_once_exact(identity).unwrap();
        let events = crate::event::tx::initial_image_pair::prepare_initial_image_local_event_pair(
            &binding,
            [abi::initial_image_export::InitialImageExportEventRequestV1 { rate: 2, burst: 3 }; 2],
        )
        .unwrap();
        let resource = ResId::make(
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            0x06fa_7101,
        );
        let projection_claim = crate::RES_TABLE
            .claim_with_publication_custody(resource, pid)
            .unwrap();
        let projection = Capability {
            res_id: resource.0,
            rights: crate::cap::Rights::R.bits(),
            mac: crate::cap::make_mac(resource.0, crate::cap::Rights::R.bits()),
        };
        let mut owner = initial_export::reserve_from_claims_exact(
            &binding,
            projection,
            &projection_claim,
            &events,
            NamespaceId::root(),
        )
        .unwrap()
        .commit_hidden_infallible();
        assert!(
            owner.mark_visible_retained(identity).is_err(),
            "claims that are not materialized cannot become visible"
        );
        let events = events.materialize_hidden_infallible();
        let mut projection_pin = projection_claim.complete_publication_with_dependency_pin();
        assert!(owner.mark_visible_retained(identity_for(pid, 46)).is_err());
        owner.mark_visible_retained(identity).unwrap();
        assert!(owner.mark_visible_retained(identity).is_err());
        drop(binding);
        claim
            .publish_initial_image_exact(pid)
            .unwrap_or_else(|_| panic!("publish actual retained table claim"));
        assert!(owner.resident_exact(identity));
        let capabilities = owner.capabilities();
        let table = CAP_TABLES.lock().tables[pid_index(pid)].clone();
        assert!(owner.terminal_table_matches_exact(&table, identity, capabilities));
        // Pure terminal predicate only: no fake Proc/admission permit or guest execution.
        for mutation in 0..12 {
            let mut changed = table.clone();
            let mut expected = identity;
            let mut caps = capabilities;
            match mutation {
                0 => expected = identity_for(pid + 1, 45),
                1 => expected = identity_for(pid, 46),
                2 => caps.swap(1, 2),
                3 => changed.phase = CAP_TABLE_SEALED,
                4 => changed.owner_pid = pid + 1,
                5 => changed.protected_endpoint_slot_count = 1,
                6 => changed.cohort_root = identity.root(),
                7 => changed.slots[0].publication_epoch += 1,
                8 => changed.slots[1].namespace = NamespaceId::unbound(),
                9 => changed.slots[3] = changed.slots[0],
                10 => {
                    changed.slots[3] = CapSlot {
                        cap: Capability {
                            res_id: ResId::make(
                                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                                0x06fa_7102,
                            )
                            .0,
                            rights: crate::cap::Rights::R.bits(),
                            mac: 0,
                        },
                        namespace: NamespaceId::root(),
                        domain: CapabilityDomain::PID,
                        publication_epoch: 1,
                        valid: true,
                    }
                }
                _ => changed.slots[2].cap.mac ^= 1,
            }
            assert!(
                !owner.terminal_table_matches_exact(&changed, expected, caps),
                "terminal shape mutation {mutation}"
            );
        }
        // The actual runtime stores this visible owner in ManuallyDrop until
        // its terminal seal commits. This fixture has no Proc retirement owner.
        core::mem::forget(owner);
        assert_eq!(
            CAP_TABLES.lock().tables[pid_index(pid)]
                .slots
                .iter()
                .filter(|slot| slot.valid)
                .count(),
            3
        );
        // Explicit host-fixture cleanup; this is not an actual retirement acceptance.
        reset_test_tables(&[pid]);
        drop(events);
        projection_pin
            .release_owned_resource_exact(resource, pid)
            .unwrap();
        drop(projection_pin);
        assert_eq!(crate::RES_TABLE.owner_of(resource), Some(0));
    }

    #[test]
    fn initial_image_claim_publication_consumes_only_the_exact_owner() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = (0x6a22 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa2;
        let stale_pid = (0x6a21 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa2;
        reset_test_tables(&[pid]);
        let empty = raw_cap_table_state(pid);
        let owner = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid)
            .expect("claim initial-image publication");
        let reserved = raw_cap_table_state(pid);
        let owner = owner
            .publish_initial_image_exact(stale_pid)
            .expect_err("another full PID cannot consume this claim");
        assert!(owner.resident_exact());
        assert!(raw_cap_table_state(pid) == reserved);
        drop(owner);
        assert!(raw_cap_table_state(pid) == empty);

        let owner = CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid)
            .expect("reclaim the table after exact rollback");
        CAP_TABLES.lock().tables[pid_index(pid)].phase = CAP_TABLE_ACTIVE;
        let active = raw_cap_table_state(pid);
        let owner = owner
            .publish_initial_image_exact(pid)
            .expect_err("a published table cannot be published again through the claim");
        assert!(raw_cap_table_state(pid) == active);
        // Restore the test's injected phase, preserving the actual claim so
        // the normal publication consumes it instead of rolling it back.
        CAP_TABLES.lock().tables[pid_index(pid)].phase = CAP_TABLE_RESERVED;
        assert!(owner.publish_initial_image_exact(pid).is_ok());
        let published = raw_cap_table_state(pid);
        assert_eq!(published.0, pid);
        assert_eq!(published.1, CAP_TABLE_ACTIVE);
        assert!(!generation_claim_is_exact(pid));
        assert!(CapTableUnpublishedGenerationClaimOwnerV1::claim_exact(pid).is_none());
        reset_test_tables(&[pid]);
    }

    fn cohort_pair_preflight_fixture()
    -> [CapTableCohortPairPreflightEntryV1; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1] {
        let pids = [
            (0x6a1b << abi::proc::PID_INDEX_BITS_V1) | 0x0fcb,
            (0x6a1c << abi::proc::PID_INDEX_BITS_V1) | 0x0fcc,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x89_0000,
                47,
                u64::from(pids[0]),
            )
            .expect("valid first pair preflight identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x8a_0000,
                49,
                u64::from(pids[1]),
            )
            .expect("valid second pair preflight identity"),
        ];
        core::array::from_fn(|index| {
            let mut table = CapTable::new();
            table.owner_pid = pids[index];
            table.phase = CAP_TABLE_RESERVED;
            table.cohort_root = identities[index].root();
            table.cohort_root_generation = identities[index].root_generation();
            table.cohort_pair_peer_pid = pids[1usize.wrapping_sub(index)];
            table.cohort_pair_ordinal = index as u8;
            CapTableCohortPairPreflightEntryV1 {
                identity: identities[index],
                table_index: pid_index(pids[index]),
                table: CapTableCohortObservationV1::capture(&table),
            }
        })
    }

    #[test]
    fn cohort_pair_preflight_rejects_every_second_member_or_authority_drift_mutation_zero() {
        for case in 0..12 {
            let mut entries = cohort_pair_preflight_fixture();
            match case {
                0 => entries[1].table.owner_pid ^= 1,
                1 => entries[1].identity = entries[0].identity,
                2 => entries.swap(0, 1),
                3 => entries[1].table_index = entries[0].table_index,
                4 => {
                    let first = entries[0].table_index;
                    entries[0].table_index = entries[1].table_index;
                    entries[1].table_index = first;
                }
                5 => entries[1].table.cohort_root_generation ^= 1,
                6 => {
                    let first = entries[0].table.cohort_root_generation;
                    entries[0].table.cohort_root_generation =
                        entries[1].table.cohort_root_generation;
                    entries[1].table.cohort_root_generation = first;
                }
                7 => entries[1].table.cohort_pair_ordinal = 0,
                8 => {
                    entries[0].table.cohort_pair_ordinal = 1;
                    entries[1].table.cohort_pair_ordinal = 0;
                }
                9 => entries[1].table.phase = CAP_TABLE_SEALED,
                10 => entries[1].table.cohort_pair_peer_pid ^= 1,
                11 => entries[1].table.cohort_root ^= 1,
                _ => unreachable!(),
            }
            let mut callback_count = 0usize;
            assert!(
                !cap_table_cohort_pair_preflight_then_apply_exact_v1(
                    &entries,
                    CAP_TABLE_RESERVED,
                    CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1,
                    |_| callback_count += 1,
                ),
                "negative pair preflight case {case} unexpectedly admitted",
            );
            assert_eq!(
                callback_count, 0,
                "negative pair preflight case {case} mutated before rejecting",
            );
        }
    }

    #[test]
    fn cohort_pair_reverse_rollback_order_and_terminal_member_set_are_exact() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let entries = cohort_pair_preflight_fixture();
        let mut applied = [usize::MAX; CAP_TABLE_COHORT_PAIR_PARTICIPANT_COUNT_V1];
        let mut cursor = 0usize;
        assert!(cap_table_cohort_pair_preflight_then_apply_exact_v1(
            &entries,
            CAP_TABLE_RESERVED,
            CAP_TABLE_COHORT_PAIR_REVERSE_ORDINALS_V1,
            |ordinal| {
                applied[cursor] = ordinal;
                cursor += 1;
            },
        ));
        assert_eq!(applied, [1, 0]);

        let pids = [
            entries[0].identity.full_pid(),
            entries[1].identity.full_pid(),
        ];
        reset_test_tables(&pids);
        let mut active_tables = CAP_TABLES.lock();
        for entry in entries {
            let mut table = entry.table;
            table.phase = CAP_TABLE_ACTIVE;
            active_tables.tables[entry.table_index] = table.into_empty_ram_table_for_test();
        }
        let pair_members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<2>::from_sorted(&pids)
                .expect("canonical terminal pair members");
        let scalar_member =
            crate::sched::execution_retirement_core::ExactPidSetV1::<2>::from_sorted(&[pids[0]])
                .expect("canonical scalar terminal member");
        assert!(terminal_member_set_preserves_exact_cohort_pairs_v1(
            &active_tables,
            &pair_members,
        ));
        assert!(
            !terminal_member_set_preserves_exact_cohort_pairs_v1(&active_tables, &scalar_member,),
            "scalar retirement admitted one member of a retained pair",
        );
        for pid in pids {
            let table = &mut active_tables.tables[pid_index(pid)];
            table.clear();
            table.owner_pid = 0;
            table.phase = CAP_TABLE_FREE;
        }
    }

    #[test]
    fn pair_claim_borrow_and_transfer_reject_wrong_or_reordered_markers_without_mutation() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x6a1d << abi::proc::PID_INDEX_BITS_V1) | 0x0fcd,
            (0x6a1e << abi::proc::PID_INDEX_BITS_V1) | 0x0fce,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x8b_0000,
                51,
                u64::from(pids[0]),
            )
            .expect("valid first mutual-rejection identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x8c_0000,
                53,
                u64::from(pids[1]),
            )
            .expect("valid second mutual-rejection identity"),
        ];
        for drift in 0..2 {
            reset_test_tables(&pids);
            let mut owner = claim_unpublished_generation_owner_pair_exact(identities)
                .expect("claim marker-drift pair generations");
            {
                let mut guard = CAP_TABLES.lock();
                match drift {
                    0 => {
                        guard.tables[pid_index(pids[1])].cohort_pair_peer_pid = pids[1];
                    }
                    1 => {
                        guard.tables[pid_index(pids[0])].cohort_pair_ordinal = 1;
                        guard.tables[pid_index(pids[1])].cohort_pair_ordinal = 0;
                    }
                    _ => unreachable!(),
                }
            }
            let drifted = [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])];
            assert!(
                bind_unpublished_generation_claim_pair_exact(&owner, identities).is_err(),
                "pair borrow admitted marker drift {drift}",
            );
            owner = match bind_cohort_generation_claim_owner_pair_exact(owner, identities) {
                Ok(_) => panic!("pair transfer admitted marker drift {drift}"),
                Err(owner) => owner,
            };
            assert!(
                [raw_cap_table_state(pids[0]), raw_cap_table_state(pids[1])] == drifted,
                "marker drift rejection mutated either table; drift={drift}",
            );
            {
                let mut guard = CAP_TABLES.lock();
                for ordinal in CAP_TABLE_COHORT_PAIR_FORWARD_ORDINALS_V1 {
                    let table = &mut guard.tables[pid_index(pids[ordinal])];
                    table.cohort_pair_peer_pid = pids[1usize.wrapping_sub(ordinal)];
                    table.cohort_pair_ordinal = ordinal as u8;
                }
            }
            assert!(owner.resident_exact());
            drop(owner);
            for pid in pids {
                assert_eq!(raw_cap_table_state(pid).0, 0);
                assert_eq!(raw_cap_table_state(pid).1, CAP_TABLE_FREE);
            }
        }
    }

    #[test]
    fn hidden_cohort_cap_table_drop_restores_exact_empty_slot() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = (0x03f7 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd7;
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x77_0000,
                29,
                u64::from(pid),
            )
            .expect("valid cohort CapTable identity");
        reset_test_tables(&[pid]);
        assert!(claim_generation(pid));
        let custody = bind_cohort_generation_claim_exact(identity)
            .expect("bind exact cohort CapTable claim")
            .finish_hidden_staging_infallible();
        assert!(!runtime_generation_is_published_exact(pid));
        {
            let guard = CAP_TABLES.lock();
            let table = guard.tables[pid_index(pid)].clone();
            assert_eq!(table.phase, CAP_TABLE_ACTIVE);
            assert_eq!(table.cohort_root, identity.root());
            assert_eq!(table.cohort_root_generation, identity.root_generation());
        }
        drop(custody);
        let guard = CAP_TABLES.lock();
        let table = guard.tables[pid_index(pid)].clone();
        assert_eq!(table.owner_pid, 0);
        assert_eq!(table.phase, CAP_TABLE_FREE);
        assert_eq!(table.cohort_root, 0);
        assert_eq!(table.cohort_root_generation, 0);
    }

    #[test]
    fn cap_table_common_pair_hidden_drop_frees_both_tables_and_reuse_is_exact() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pids = [
            (0x03f8 << abi::proc::PID_INDEX_BITS_V1) | 0x0e8,
            (0x03f8 << abi::proc::PID_INDEX_BITS_V1) | 0x0e9,
        ];
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[0],
                0x78_0000,
                31,
                u64::from(pids[0]),
            )
            .expect("valid first common-pair CapTable identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pids[1],
                0x79_0000,
                37,
                u64::from(pids[1]),
            )
            .expect("valid second common-pair CapTable identity"),
        ];

        reset_test_tables(&pids);
        let owner = claim_unpublished_generation_owner_pair_exact(identities)
            .expect("claim exact common-pair CapTable generations");
        let pair = bind_cohort_generation_claim_owner_pair_exact(owner, identities)
            .unwrap_or_else(|_| panic!("bind exact common-pair CapTable owner"));
        assert!(!pair.hidden_resident_exact());
        let pair = pair.finish_hidden_staging_infallible();
        assert!(pair.hidden_resident_exact());
        drop(pair);
        {
            let tables = CAP_TABLES.lock();
            for pid in pids {
                let table = tables.tables[pid_index(pid)].clone();
                assert_eq!(table.owner_pid, 0);
                assert_eq!(table.phase, CAP_TABLE_FREE);
            }
        }

        let owner = claim_unpublished_generation_owner_pair_exact(identities)
            .expect("reclaim exact common-pair CapTable generations");
        let mut pair = bind_cohort_generation_claim_owner_pair_exact(owner, identities)
            .unwrap_or_else(|_| panic!("rebind exact common-pair CapTable owner"))
            .finish_hidden_staging_infallible();
        pair.phase = CapTableCohortCustodyPhaseV1::VisibleRetained;
        assert!(pair.visible_retained_exact());
        // Dropping a visible pair stops the kernel, so the test keeps it.
        core::mem::forget(pair);
        for pid in pids {
            assert!(
                !claim_generation(pid),
                "a visible pair table must reject generation reuse"
            );
        }
        {
            let tables = CAP_TABLES.lock();
            for pid in pids {
                let table = tables.tables[pid_index(pid)].clone();
                assert_eq!(table.owner_pid, pid);
                assert_eq!(table.phase, CAP_TABLE_ACTIVE);
            }
        }
        reset_test_tables(&pids);
    }

    struct ProtectedEndpointPairTestCleanup {
        pids: [u32; 2],
        resources: [ResId; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        resource_owner: u32,
    }

    impl Drop for ProtectedEndpointPairTestCleanup {
        fn drop(&mut self) {
            reset_test_tables(&self.pids);
            for resource in self.resources {
                let _ = crate::RES_TABLE.release(resource, self.resource_owner);
            }
        }
    }

    fn protected_endpoint_pair_test_binding(
        full_pid: u32,
        root: u64,
    ) -> CapTableUnpublishedGenerationBindingV1<'static> {
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                full_pid,
                root,
                1,
                u64::from(full_pid),
            )
            .expect("valid exact protected-endpoint test identity");
        CapTableUnpublishedGenerationBindingV1 {
            identity,
            provenance: CapTableUnpublishedGenerationBindingProvenanceV1::Scalar,
            _generation_borrow: PhantomData,
            _not_send_sync: PhantomData,
        }
    }

    fn protected_endpoint_pair_test_projections(
        resources: [ResId; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        authorities: [crate::cap::res_table::ResAuthoritySnapshotV1;
            PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        local_role: abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1,
        namespace: NamespaceId,
    ) -> [CapTableUnpublishedProjectionV1; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1] {
        core::array::from_fn(|index| {
            let rights = if index
                < abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
            {
                abi::protected_endpoint::protected_endpoint_region_rights_v1(
                    (index + 1) as u16,
                    local_role as u16,
                )
            } else {
                let direction = if index
                    == abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
                {
                    abi::protected_endpoint::ProtectedEndpointRegionRoleV1::RequestData
                } else {
                    abi::protected_endpoint::ProtectedEndpointRegionRoleV1::ResponseData
                };
                abi::protected_endpoint::protected_endpoint_eventtx_rights_v1(
                    direction as u16,
                    local_role as u16,
                )
            }
            .expect("canonical protected-endpoint test rights");
            let capability = Capability {
                res_id: resources[index].0,
                rights,
                mac: crate::cap::make_mac(resources[index].0, rights),
            };
            CapTableUnpublishedProjectionV1::new(
                capability,
                authorities[index],
                namespace,
                CapabilityDomain::PID,
            )
            .expect("exact protected-endpoint test projection")
        })
    }

    #[derive(Clone, Copy)]
    enum ProtectedEndpointPairWitnessStage {
        ReservedHidden,
        ActiveHidden,
        ActiveVisible,
    }

    struct ProtectedEndpointPairWitnessFixture {
        custody: Option<CapTableUnpublishedEndpointPairCustodyV1>,
        cohort_pair: Option<CapTableCohortGenerationPairCustodyV1>,
        _cleanup: ProtectedEndpointPairTestCleanup,
        pids: [u32; 2],
        resources: [ResId; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        resource_owner: u32,
        producer_tokens: [Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
        consumer_tokens: [Capability; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1],
    }

    impl ProtectedEndpointPairWitnessFixture {
        fn new(tag: u32) -> Self {
            Self::new_at_stage(tag, ProtectedEndpointPairWitnessStage::ActiveVisible)
        }

        fn new_at_stage(tag: u32, stage: ProtectedEndpointPairWitnessStage) -> Self {
            crate::cap::init_secret(&[0x62; 32]);
            let generation = (tag & 0x0fff).max(1);
            let producer_pid = (generation << abi::proc::PID_INDEX_BITS_V1) | 0x0e1;
            let consumer_pid = (generation << abi::proc::PID_INDEX_BITS_V1) | 0x0e2;
            let resource_owner = (generation << abi::proc::PID_INDEX_BITS_V1) | 0x0e3;
            let resource_base = 0x063_0000 + ((tag & 0xff) << 8);
            let resources = core::array::from_fn(|index| {
                let resource_type = if index
                    < abi::protected_endpoint::PRODUCER_ISOLATED_SPSC_REGIONS_PER_ENDPOINT_V1
                {
                    abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
                } else {
                    abi::capability::EVENT_TX_RESOURCE_TYPE_V1
                };
                ResId::make(resource_type, resource_base + index as u32 + 1)
            });
            let pids = [producer_pid, consumer_pid];
            reset_test_tables(&pids);
            for resource in resources {
                crate::RES_TABLE
                    .claim(resource, resource_owner)
                    .expect("claim isolated protected-endpoint witness resource");
            }
            let cleanup = ProtectedEndpointPairTestCleanup {
                pids,
                resources,
                resource_owner,
            };
            let identities = [
                crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                    producer_pid,
                    0x0640_0000 + u64::from(tag) * 0x20_0000,
                    1,
                    u64::from(producer_pid),
                )
                .expect("valid producer protected-endpoint witness identity"),
                crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                    consumer_pid,
                    0x0650_0000 + u64::from(tag) * 0x20_0000,
                    1,
                    u64::from(consumer_pid),
                )
                .expect("valid consumer protected-endpoint witness identity"),
            ];
            let owner = claim_unpublished_generation_owner_pair_exact(identities)
                .expect("claim exact protected-endpoint witness generations");
            let authorities = resources.map(|resource| {
                crate::RES_TABLE
                    .authority_snapshot_of(resource)
                    .expect("live protected-endpoint witness authority")
            });
            let producer_projections = protected_endpoint_pair_test_projections(
                resources,
                authorities,
                abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1::Producer,
                NamespaceId::new(0x6301),
            );
            let consumer_projections = protected_endpoint_pair_test_projections(
                resources,
                authorities,
                abi::protected_endpoint::ProducerIsolatedSpscLocalRoleV1::Consumer,
                NamespaceId::new(0x6302),
            );
            let producer_tokens = producer_projections.map(|projection| projection.capability());
            let consumer_tokens = consumer_projections.map(|projection| projection.capability());
            let mut custody = {
                let [producer, consumer] =
                    bind_unpublished_generation_claim_pair_exact(&owner, identities)
                        .expect("borrow exact generation claim pair");
                let preflight = || {
                    preflight_unpublished_protected_endpoint_pair_exact(&producer, &consumer)
                        .expect("empty exact witness target pair preflight")
                };
                // A missing slot, or the producer's rights for the consumer, reserves nothing.
                for wrong in [&consumer_projections[..5], &producer_projections[..]] {
                    assert!(
                        reserve_unpublished_protected_endpoint_pair_exact(
                            preflight(),
                            &producer,
                            &consumer,
                            &producer_projections,
                            wrong,
                        )
                        .is_err()
                    );
                }
                reserve_unpublished_protected_endpoint_pair_exact(
                    preflight(),
                    &producer,
                    &consumer,
                    &producer_projections,
                    &consumer_projections,
                )
                .expect("reserve exact protected-endpoint witness pair")
                .commit_hidden_infallible()
            };
            let cohort_pair = bind_cohort_generation_claim_owner_pair_exact(owner, identities)
                .unwrap_or_else(|_| panic!("transfer exact witness generation pair"));
            let cohort_pair = match stage {
                ProtectedEndpointPairWitnessStage::ReservedHidden => cohort_pair,
                ProtectedEndpointPairWitnessStage::ActiveHidden
                | ProtectedEndpointPairWitnessStage::ActiveVisible => {
                    cohort_pair.finish_hidden_staging_infallible()
                }
            };
            if matches!(stage, ProtectedEndpointPairWitnessStage::ActiveVisible) {
                let endpoint_set_digest =
                    [u8::try_from(tag & 0xff).expect("bounded witness fixture tag"); 32];
                assert_ne!(endpoint_set_digest, [0; 32]);
                let binding = CapTableEndpointSetReceiptBindingV1 {
                    participants: identities,
                    target_projection_digests: custody.target_projection_digests(),
                    endpoint_set_digest,
                    _not_send_sync: PhantomData,
                };
                custody
                    .mark_visible_retained(binding)
                    .expect("mark exact witness projection visible retained");
            }
            Self {
                custody: Some(custody),
                cohort_pair: Some(cohort_pair),
                _cleanup: cleanup,
                pids,
                resources,
                resource_owner,
                producer_tokens,
                consumer_tokens,
            }
        }

        fn custody(&self) -> &CapTableUnpublishedEndpointPairCustodyV1 {
            self.custody
                .as_ref()
                .expect("protected-endpoint witness custody remains present")
        }
    }

    impl Drop for ProtectedEndpointPairWitnessFixture {
        fn drop(&mut self) {
            if let Some(custody) = self.custody.take() {
                if custody.terminal {
                    drop(custody);
                } else {
                    match custody.phase {
                        CapTableUnpublishedBatchPhaseV1::Hidden => custody.rollback_hidden(),
                        // The slots stay until the pair cleanup below.
                        CapTableUnpublishedBatchPhaseV1::VisibleRetained => {
                            core::mem::forget(custody);
                        }
                    }
                }
            }
            drop(self.cohort_pair.take());
        }
    }

    #[test]
    fn activated_endpoint_projection_is_checked_against_live_slots_and_resources() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        let fixture = ProtectedEndpointPairWitnessFixture::new(0x64);
        let custody = fixture.custody();
        let targets = custody.targets;
        let snapshot = CapTableProtectedEndpointActivationSnapshotV1 {
            identities: custody.identities(),
            slot_indices: targets.map(|target| target.slot_indices),
            publications: custody.publication_identities(),
            namespaces: targets.map(|target| target.published_slots.map(|slot| slot.namespace)),
            domains: targets.map(|target| target.published_slots.map(|slot| slot.domain)),
            authorities: targets.map(|target| target.authorities),
            endpoint_set_digest: [0x64; 32],
        };
        let check = |index, tokens: &[_; PROTECTED_ENDPOINT_EXACT_TARGET_CAP_COUNT_V1]| {
            snapshot.revalidate_local_projection_exact(index, tokens)
        };
        let (own, peer) = (fixture.producer_tokens, fixture.consumer_tokens);
        let witness = check(0, &own).expect("first member is live");
        assert_eq!(witness.identity(), custody.identities()[0]);
        assert_ne!(witness, check(1, &peer).expect("second member is live"));

        let (mut reordered, mut forged, mut repeated) = (own, own, own);
        reordered.swap(0, 1);
        forged[0].mac ^= 1;
        repeated[1] = repeated[0];
        for (index, tokens) in [
            (2, own),
            (0, peer),
            (0, reordered),
            (0, forged),
            (0, repeated),
        ] {
            assert!(check(index, &tokens).is_none());
        }

        let table_index = targets[0].table_index;
        let original = CAP_TABLES.lock().tables[table_index].clone();
        for drift in 0..3 {
            {
                let mut tables = CAP_TABLES.lock();
                let table = &mut tables.tables[table_index];
                match drift {
                    0 => table.cohort_pair_peer_pid ^= 1,
                    1 => table.cohort_root ^= 0x1000,
                    _ => table.slots[targets[0].slot_indices[0]].publication_epoch += 0x1000,
                }
            }
            assert!(check(0, &own).is_none(), "drift {drift}");
            CAP_TABLES.lock().tables[table_index] = original.clone();
        }
        assert!(check(0, &own).is_some());

        let resource = fixture.resources[0];
        crate::RES_TABLE
            .release(resource, fixture.resource_owner)
            .expect("release one endpoint resource");
        crate::RES_TABLE
            .claim(resource, fixture.resource_owner)
            .expect("claim it again");
        assert!(check(0, &own).is_none(), "a new incarnation must not match");

        drop(fixture);

        // Dropping a pair that was never made visible gives its slots back.
        for (tag, stage) in [
            (0x68, ProtectedEndpointPairWitnessStage::ReservedHidden),
            (0x69, ProtectedEndpointPairWitnessStage::ActiveHidden),
        ] {
            let mut fixture = ProtectedEndpointPairWitnessFixture::new_at_stage(tag, stage);
            let targets = fixture.custody().targets;
            drop(fixture.custody.take());
            let tables = CAP_TABLES.lock();
            for target in targets {
                let table = &tables.tables[target.table_index];
                assert_eq!(table.protected_endpoint_slot_count, 0);
                for (index, slot) in target.slot_indices.into_iter().zip(target.previous_slots) {
                    assert!(table.slots[index] == slot, "rollback restores the slot");
                }
            }
        }
    }

    #[test]
    fn protected_endpoint_seventeenth_per_target_is_pair_mutation_zero() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let _resources = crate::cap::res_table::lock_shared_res_table_test_fixture();
        let producer_pid = (0x63 << abi::proc::PID_INDEX_BITS_V1) | 0x0e1;
        let consumer_pid = (0x63 << abi::proc::PID_INDEX_BITS_V1) | 0x0e2;
        struct Reset([u32; 2]);
        impl Drop for Reset {
            fn drop(&mut self) {
                reset_test_tables(&self.0);
            }
        }
        reset_test_tables(&[producer_pid, consumer_pid]);
        let _reset = Reset([producer_pid, consumer_pid]);
        {
            let mut tables = CAP_TABLES.lock();
            assert!(tables.claim_generation(producer_pid));
            assert!(tables.claim_generation(consumer_pid));
            tables.tables[pid_index(producer_pid)]
                .protected_endpoint_slot_count =
                abi::protected_endpoint::
                    PRODUCER_ISOLATED_SPSC_ENDPOINT_CAP_SLOTS_PER_ADDRESS_SPACE_V1
                    as u8;
        }
        let producer = protected_endpoint_pair_test_binding(producer_pid, 0x0630_0000);
        let consumer = protected_endpoint_pair_test_binding(consumer_pid, 0x0631_0000);
        let before = {
            let tables = CAP_TABLES.lock();
            (
                tables.next_publication_epoch,
                tables.tables[pid_index(producer_pid)].clone(),
                tables.tables[pid_index(consumer_pid)].clone(),
            )
        };
        assert!(
            preflight_unpublished_protected_endpoint_pair_exact(&producer, &consumer,).is_err(),
            "the seventeenth endpoint must fail before either target mutates"
        );
        let tables = CAP_TABLES.lock();
        let producer_after = tables.tables[pid_index(producer_pid)].clone();
        let consumer_after = tables.tables[pid_index(consumer_pid)].clone();
        assert_eq!(tables.next_publication_epoch, before.0);
        assert!(producer_after.slots == before.1.slots);
        assert!(consumer_after.slots == before.2.slots);
        assert_eq!(
            producer_after.protected_endpoint_slot_count,
            before.1.protected_endpoint_slot_count
        );
        assert_eq!(
            consumer_after.protected_endpoint_slot_count,
            before.2.protected_endpoint_slot_count
        );
        assert_eq!(producer_after.owner_pid, before.1.owner_pid);
        assert_eq!(consumer_after.owner_pid, before.2.owner_pid);
        assert_eq!(producer_after.phase, before.1.phase);
        assert_eq!(consumer_after.phase, before.2.phase);
    }

    pub(super) fn activate(tables: &mut CapTableSet, pid: u32) {
        assert!(tables.claim_generation(pid));
        assert!(tables.publish_generation(pid));
    }

    fn sample_cap(res: ResId) -> Capability {
        Capability {
            res_id: res.0,
            rights: 0x55,
            mac: 0xAA55_AA55_AA55_AA55,
        }
    }

    fn sample_resource_authority(owner: u32) -> crate::cap::res_table::ResAuthoritySnapshotV1 {
        crate::cap::res_table::ResAuthoritySnapshotV1 {
            meta: crate::cap::res_table::ResMeta {
                owner,
                generation: 1,
                key_id: 0,
                expiry: 0,
            },
            incarnation: 1,
        }
    }

    #[test]
    fn resource_observation_core_matches_original_predicate_and_independent_cases() {
        // Retain the pre-extraction production expression as a reference. It
        // uses the real ABI equality implementations, not the new scalar core.
        fn original(
            table: &CapTable,
            slot: CapSlot,
            pid: u32,
            cap: Capability,
            required_rights: u32,
            expected_scope: Option<(NamespaceId, CapabilityDomain)>,
            capability_valid: bool,
        ) -> bool {
            table.owner_pid == pid
                && table.phase == 2
                && slot.valid
                && slot.publication_epoch != 0
                && slot.cap == cap
                && cap.rights & required_rights == required_rights
                && expected_scope.map_or(true, |(namespace, domain)| {
                    slot.namespace == namespace && slot.domain == domain
                })
                && capability_valid
        }

        let mut table = CapTable::new();
        let mut cases = 0;
        let mut accepted = 0;
        for pid in [0, 1, 0x1001, u32::MAX] {
            for required in [0u32, 1, 3, 1 << 31, u32::MAX] {
                for mac in [0, 1, u64::MAX] {
                    for raw_scope in [None, Some((0, 0)), Some((u32::MAX, u16::MAX))] {
                        for epoch in [1, u64::MAX] {
                            for token_field in 0..3 {
                                for faults in 0u16..256 {
                                    table.owner_pid = pid ^ u32::from(faults & 1 != 0);
                                    table.phase = if faults & 2 == 0 {
                                        2
                                    } else {
                                        [0, 1, 3][token_field]
                                    };
                                    let cap = Capability {
                                        res_id: pid,
                                        rights: if faults & 32 == 0 {
                                            required | 4
                                        } else {
                                            // Remove one required bit; when required is zero,
                                            // insufficient rights is deliberately impossible.
                                            required & !(required & required.wrapping_neg())
                                        },
                                        mac,
                                    };
                                    let (namespace, domain) = raw_scope.unwrap_or((17, 0x8001));
                                    let mut slot = CapSlot {
                                        cap,
                                        namespace: NamespaceId::new(namespace),
                                        domain: CapabilityDomain::from_raw(domain),
                                        publication_epoch: if faults & 8 == 0 { epoch } else { 0 },
                                        valid: faults & 4 == 0,
                                    };
                                    if faults & 16 != 0 {
                                        match token_field {
                                            0 => slot.cap.res_id ^= 1,
                                            1 => slot.cap.rights ^= 1,
                                            _ => slot.cap.mac ^= 1,
                                        }
                                    }
                                    if faults & 64 != 0 {
                                        if token_field == 0 {
                                            slot.namespace = NamespaceId::new(namespace ^ 1);
                                        } else {
                                            slot.domain = CapabilityDomain::from_raw(domain ^ 1);
                                        }
                                    }
                                    let scope = raw_scope.map(|(ns, domain)| {
                                        (NamespaceId::new(ns), CapabilityDomain::from_raw(domain))
                                    });
                                    let capability_valid = faults & 128 == 0;
                                    let actual = active_resource_observation_authorized_exact(
                                        &table,
                                        slot,
                                        pid,
                                        cap,
                                        required,
                                        scope,
                                        capability_valid,
                                    );
                                    assert_eq!(
                                        actual,
                                        original(
                                            &table,
                                            slot,
                                            pid,
                                            cap,
                                            required,
                                            scope,
                                            capability_valid,
                                        )
                                    );
                                    // Independent expected outcome from the injected faults,
                                    // including non-rejecting None and required_rights=0 cases.
                                    let expected = faults & 0x9f == 0
                                        && (faults & 32 == 0 || required == 0)
                                        && (faults & 64 == 0 || raw_scope.is_none());
                                    assert_eq!(
                                        actual, expected,
                                        "pid={pid} required={required} scope={raw_scope:?} token_field={token_field} faults={faults}"
                                    );
                                    cases += 1;
                                    accepted += usize::from(actual);
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 276_480);
        assert!(accepted > 0 && accepted < cases);
    }

    #[test]
    fn exact_transfer_rejects_wrong_resident_token_before_source_take() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let from = 0x4621;
        let to = 0x4622;
        reset_test_tables(&[from, to]);
        let res = ResId::make(0xA, 0x462);
        let source_cap = sample_cap(res);
        let wrong_token = Capability {
            mac: source_cap.mac ^ 1,
            ..source_cap
        };
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, from);
            activate(&mut tables, to);
            tables
                .insert(
                    from,
                    source_cap,
                    NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
                    CapabilityDomain::GENERIC,
                )
                .expect("source insert");
        }

        assert!(
            prepare_exact_transfer_with_guard(
                CAP_TABLES.lock(),
                from,
                to,
                wrong_token,
                NamespaceId::new(9),
                CapabilityDomain::NET,
                sample_resource_authority(from),
            )
            .is_err()
        );
        {
            let mut tables = CAP_TABLES.lock();
            assert_eq!(
                tables.get(from, res.0).expect("source retained").cap,
                source_cap
            );
            assert!(!tables.contains(to, res.0));
            tables.tables[pid_index(from)].phase = CAP_TABLE_SEALED;
        }
        assert!(
            prepare_exact_transfer_with_guard(
                CAP_TABLES.lock(),
                from,
                to,
                source_cap,
                NamespaceId::new(9),
                CapabilityDomain::NET,
                sample_resource_authority(from),
            )
            .is_err()
        );
        {
            let mut tables = CAP_TABLES.lock();
            assert_eq!(
                tables.tables[pid_index(from)]
                    .get(res.0)
                    .expect("sealed source retained")
                    .cap,
                source_cap
            );
            tables.tables[pid_index(from)].phase = CAP_TABLE_ACTIVE;
        }
        reset_test_tables(&[from, to]);
    }

    #[test]
    fn publication_epoch_exhaustion_is_nonwrapping_and_side_effect_free() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4624;
        let res = ResId::make(0xD, 0x467);
        let cap = sample_cap(res);
        reset_test_tables(&[pid]);
        let (result, publication_absent, next_epoch) = {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, pid);
            let saved_next_epoch = tables.next_publication_epoch;
            tables.next_publication_epoch = u64::MAX;
            let result = tables.insert(
                pid,
                cap,
                NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
                CapabilityDomain::GENERIC,
            );
            let publication_absent = !tables.contains(pid, res.0);
            let next_epoch = tables.next_publication_epoch;
            tables.next_publication_epoch = saved_next_epoch;
            (result, publication_absent, next_epoch)
        };
        assert_eq!(result, Err(CapTableError));
        assert!(publication_absent);
        assert_eq!(next_epoch, u64::MAX);
        reset_test_tables(&[pid]);
    }

    #[test]
    fn lease_revocation_removes_only_its_exact_destination_publication() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4624;
        let res = ResId::make(0xD, 0x466);
        let cap = sample_cap(res);
        reset_test_tables(&[pid]);
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, pid);
        }

        let ordinary = prepare_publication_with_guard(
            CAP_TABLES.lock(),
            pid,
            cap,
            NamespaceId::new(1),
            CapabilityDomain::PID,
            true,
        )
        .expect("ordinary delegated publication");
        let ordinary_identity = ordinary.identity();
        ordinary.commit().expect("ordinary delegation commits");
        assert_eq!(
            publication_presence_inner(ordinary_identity, false),
            CapTablePublicationPresenceVerdictV1::Exact
        );
        assert_eq!(
            reconcile_publication_removal_inner(ordinary_identity, false),
            CapTablePublicationRemovalVerdictV1::Removed
        );
        assert!(CAP_TABLES.lock().get(pid, res.0).is_none());
        assert_eq!(
            publication_presence_inner(ordinary_identity, false),
            CapTablePublicationPresenceVerdictV1::SupersededOrAbsent
        );
        assert_eq!(
            reconcile_publication_removal_inner(ordinary_identity, false),
            CapTablePublicationRemovalVerdictV1::SupersededOrAbsent
        );

        let stale = prepare_publication_with_guard(
            CAP_TABLES.lock(),
            pid,
            cap,
            NamespaceId::new(2),
            CapabilityDomain::PID,
            true,
        )
        .expect("lease-bound publication");
        let stale_identity = stale.identity();
        stale.commit().expect("lease-bound publication commits");
        let fresh = prepare_publication_with_guard(
            CAP_TABLES.lock(),
            pid,
            cap,
            NamespaceId::new(3),
            CapabilityDomain::PID,
            false,
        )
        .expect("byte-identical regrant");
        let fresh_identity = fresh.identity();
        fresh.commit().expect("fresh regrant commits");

        assert_eq!(
            publication_presence_inner(stale_identity, false),
            CapTablePublicationPresenceVerdictV1::SupersededOrAbsent
        );
        assert_eq!(
            publication_presence_inner(fresh_identity, false),
            CapTablePublicationPresenceVerdictV1::Exact
        );
        assert_eq!(
            reconcile_publication_removal_inner(stale_identity, false),
            CapTablePublicationRemovalVerdictV1::SupersededOrAbsent
        );
        let resident = CAP_TABLES
            .lock()
            .get(pid, res.0)
            .expect("fresh cap retained");
        assert_eq!(
            resident.publication_epoch,
            fresh_identity.publication_epoch()
        );
        assert_eq!(
            reconcile_publication_removal_inner(fresh_identity, false),
            CapTablePublicationRemovalVerdictV1::Removed
        );
        reset_test_tables(&[pid]);
        assert_eq!(
            publication_presence_inner(fresh_identity, false),
            CapTablePublicationPresenceVerdictV1::Busy
        );
    }

    #[test]
    fn exact_removal_custody_excludes_cap_mutation_and_restores_or_commits() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x4625;
        let res = ResId::make(0xA, 0x466);
        let cap = sample_cap(res);
        reset_test_tables(&[pid]);
        {
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, pid);
            tables
                .insert(
                    pid,
                    cap,
                    NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
                    CapabilityDomain::GENERIC,
                )
                .expect("resident capability");
        }

        let custody =
            prepare_exact_removal_inner(pid, cap, None, false).expect("exact removal custody");
        assert!(CAP_TABLES.try_lock().is_none());
        drop(custody);
        assert!(CAP_TABLES.lock().get(pid, res.0).is_some());

        let custody = prepare_exact_removal_inner(pid, cap, None, false)
            .expect("second exact removal custody");
        custody.commit();
        assert!(CAP_TABLES.lock().get(pid, res.0).is_none());
        reset_test_tables(&[pid]);
    }

    #[test]
    fn exact_transfer_destination_capacity_failure_never_takes_source() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let from = 0x4625;
        let to = 0x4626;
        reset_test_tables(&[from, to]);
        let res = ResId::make(0xA, 0x465);
        let source_cap = sample_cap(res);
        let mut tables = CAP_TABLES.lock();
        activate(&mut tables, from);
        activate(&mut tables, to);
        tables
            .insert(
                from,
                source_cap,
                NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
                CapabilityDomain::GENERIC,
            )
            .expect("source insert");
        for ordinal in 0..MAX_CAPS_PER_PROC {
            let filler = Capability {
                res_id: ResId::make(0xB, 0x1000 + ordinal as u32).0,
                rights: ordinal as u32,
                mac: ordinal as u64,
            };
            tables
                .insert(to, filler, NamespaceId::new(3), CapabilityDomain::NET)
                .expect("fill destination");
        }
        drop(tables);

        assert!(
            prepare_exact_transfer_with_guard(
                CAP_TABLES.lock(),
                from,
                to,
                source_cap,
                NamespaceId::new(9),
                CapabilityDomain::NET,
                sample_resource_authority(from),
            )
            .is_err()
        );
        let tables = CAP_TABLES.lock();
        assert_eq!(
            tables.get(from, res.0).expect("source retained").cap,
            source_cap
        );
        assert_eq!(
            tables.tables[pid_index(to)]
                .slots
                .iter()
                .filter(|slot| slot.valid)
                .count(),
            MAX_CAPS_PER_PROC
        );
        drop(tables);
        reset_test_tables(&[from, to]);
    }

    #[test]
    fn stale_generation_cannot_observe_or_clear_replacement_table() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let old_pid = 0x0001_0007;
        let new_pid = 0x0002_0007;
        reset_test_tables(&[old_pid, new_pid]);
        let mut tables = CAP_TABLES.lock();
        let res = ResId::make(0, 0x4567);
        activate(&mut tables, old_pid);
        tables
            .insert(
                old_pid,
                sample_cap(res),
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
            .expect("insert old generation");
        tables.tables[pid_index(old_pid)].clear();
        tables.tables[pid_index(old_pid)].owner_pid = 0;
        tables.tables[pid_index(old_pid)].phase = CAP_TABLE_FREE;
        activate(&mut tables, new_pid);
        tables
            .insert(
                new_pid,
                sample_cap(res),
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
            .expect("insert replacement generation");

        tables.clear_pid(old_pid);
        assert!(!tables.contains(old_pid, res.0));
        assert!(tables.contains(new_pid, res.0));
    }

    /// Every generic entry of the capability table, tried on a fresh pair of
    /// tables whose first one holds a delegable capability of `ty`. Returns the
    /// entries that did or showed something.
    fn generic_entries_that_accept(
        from: u32,
        to: u32,
        ty: u8,
        published: bool,
    ) -> Vec<&'static str> {
        use crate::sched::config;
        let members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[from])
                .unwrap();
        let res = ResId::make(ty, 0x5e1);
        let cap = Capability {
            rights: crate::cap::Rights::D.bits(),
            ..sample_cap(res)
        };
        let (space, domain) = (NamespaceId::root(), CapabilityDomain::GENERIC);
        for pid in [from, to] {
            assert!(config::claim_generation(pid));
            assert!(!published || config::publish_generation(pid));
        }
        let fresh = || {
            reset_test_tables(&[from, to]);
            let mut tables = CAP_TABLES.lock();
            activate(&mut tables, from);
            activate(&mut tables, to);
            tables.insert(from, cap, space, domain).unwrap();
            drop(tables);
            let epoch = publication_epoch_for_test(from, res).unwrap();
            CapTablePublicationIdentityV1::new(from, cap, epoch).unwrap()
        };
        let resident = |pid| publication_epoch_for_test(pid, res).is_some();
        let mut blank = [CapSnapshot {
            cap: Capability::empty(),
            namespace: space,
            domain,
        }; 2];
        let mut accepted = Vec::new();
        let mut entry = |name, attempt: &mut dyn FnMut(CapTablePublicationIdentityV1) -> bool| {
            if attempt(fresh()) {
                accepted.push(name);
            } else {
                assert!(resident(from) && !resident(to), "{name} changed a table");
            }
        };
        entry("insert", &mut |_| insert(to, cap, space, domain).is_ok());
        entry("insert_with_custody", &mut |_| {
            insert_with_publication_custody(to, cap, space, domain, true).is_ok()
        });
        entry("reserve_hidden", &mut |_| {
            reserve_hidden_publication(to, cap, space, domain, true).is_ok()
        });
        entry("exact_removal", &mut |_| {
            prepare_exact_removal(from, cap).is_ok()
        });
        entry("publication_removal", &mut |held| {
            prepare_exact_publication_removal(held).is_ok()
        });
        entry("reconcile", &mut |held| {
            reconcile_publication_removal(held) == CapTablePublicationRemovalVerdictV1::Removed
        });
        entry("exact_transfer", &mut |_| {
            let authority = sample_resource_authority(from);
            prepare_exact_transfer(from, to, cap, space, domain, authority).is_ok()
        });
        entry("delegate", &mut |_| {
            delegate_exact_with_publication_custody(from, to, cap, space, domain, true).is_ok()
        });
        entry("inherit", &mut |_| inherit_delegable(from, to) != 0);
        entry("terminal", &mut |_| {
            prepare_generation_terminal(members).is_ok()
        });
        entry("contains", &mut |_| contains(from, res));
        entry("lookup", &mut |_| lookup(from, res).is_some());
        entry("snapshot", &mut |_| snapshot(from, &mut blank) != 0);
        entry("snapshot_owned", &mut |_| {
            !snapshot_owned_v1(from, 2).unwrap().0.is_empty()
        });
        for pid in [from, to] {
            assert!(if published {
                config::release_generation(pid) == config::GenerationReleaseOutcomeV1::Released
            } else {
                config::rollback_generation_claim(pid)
            });
        }
        reset_test_tables(&[from, to]);
        accepted
    }

    /// A resident capability of a protected type is out of reach of every
    /// generic entry; the same call accepts an ordinary type.
    #[test]
    fn protected_types_are_refused_by_every_generic_entry() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let (from, to) = (
            (0x6b18 << abi::proc::PID_INDEX_BITS_V1) | 0x0e98,
            (0x6b18 << abi::proc::PID_INDEX_BITS_V1) | 0x0e99,
        );
        assert_eq!(generic_entries_that_accept(from, to, 0x06, true).len(), 14);
        for ty in [
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            abi::capability::IOMMU_RESOURCE_TYPE_V2,
        ] {
            let accepted = generic_entries_that_accept(from, to, ty, true);
            assert!(accepted.is_empty(), "{accepted:?}");
        }
    }

    /// A process whose generation is claimed but not published yet cannot use
    /// its table through any generic entry.
    #[test]
    fn an_unpublished_generation_is_refused_by_every_generic_entry() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let (from, to) = (
            (0x6b19 << abi::proc::PID_INDEX_BITS_V1) | 0x0e9a,
            (0x6b19 << abi::proc::PID_INDEX_BITS_V1) | 0x0e9b,
        );
        let accepted = generic_entries_that_accept(from, to, 0x06, false);
        assert!(accepted.is_empty(), "{accepted:?}");
    }

    #[test]
    fn sealed_inventory_remains_observable_without_reopening_active_authority() {
        let _serial = CAP_TABLE_TEST_LOCK.lock();
        let pid = 0x0004_0009;
        reset_test_tables(&[pid]);
        let mut tables = CAP_TABLES.lock();
        let res = ResId::make(5, 1);
        activate(&mut tables, pid);
        tables
            .insert(
                pid,
                sample_cap(res),
                NamespaceId::root(),
                CapabilityDomain::GENERIC,
            )
            .expect("insert resource capability");

        tables.tables[pid_index(pid)].phase = CAP_TABLE_SEALED;
        assert!(tables.sealed_resource_present(pid, res.0));
    }
}
