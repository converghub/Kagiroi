use crate::cap::resid::ResId;
use alloc::vec::Vec;
use core::{
    marker::PhantomData,
    mem::ManuallyDrop,
    sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
};
use sha2::{Digest, Sha256};

/// Bounded global identity inventory, shared by all address spaces. Live
/// image pages and unmapped RAM both consume slots; a per-process token
/// storage limit cannot serve as the global multiplexing limit. Slot indices
/// remain stable for exact owner/pin custody, including at full capacity.
pub const RES_TABLE_SIZE: usize = if cfg!(all(
    target_arch = "aarch64",
    feature = "aarch64-large-user-images"
)) {
    // A 200 MiB verified snapshot and its independent staged image alone
    // require 102,400 identities while the original desktop stays resident.
    262_144
} else {
    65_536
};

#[unsafe(no_mangle)]
pub static RES_TABLE: ResTable<RES_TABLE_SIZE> = ResTable::new();

// Keep the fixed protection metadata within its explicit memory budget.
const _: () = assert!(core::mem::size_of::<ResTable<RES_TABLE_SIZE>>() <= RES_TABLE_SIZE * 48);
#[cfg(test)]
static SHARED_RES_TABLE_TEST_FIXTURE_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

/// Serialize tests that mutate the process-wide [`RES_TABLE`].
///
/// Test-local `ResTable` instances do not need this guard. Cross-module tests
/// using the shared table must also use unique `ResId`s and return every owned
/// resource before releasing the guard.
#[cfg(test)]
pub(crate) fn lock_shared_res_table_test_fixture() -> crate::sync::MutexGuard<'static, ()> {
    SHARED_RES_TABLE_TEST_FIXTURE_LOCK.lock()
}

const OWNER_LOCKED: u32 = u32::MAX;

/// Immutable for one resource identity; written only while its slot is locked.
/// An unowned allocator tombstone is not a hardware discovery inventory entry.
#[derive(Clone, Copy)]
enum ResIdentityOriginV1 {
    Dynamic = 0,
    RegisteredHardware = 1,
}

const GROUP_EXIT_IDLE: u64 = 0;
const GROUP_EXIT_INSTALLING: u64 = 1;
const GROUP_EXIT_ACTIVE: u64 = 2;
const RES_CONTIGUOUS_GROUP_AUTHORITY_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.res.contiguous-group-authority.v1\0";

pub struct ResTable<const N: usize> {
    slots: [AtomicU64; N],
    meta: [AtomicU64; N],
    incarnations: [AtomicU64; N],
    origins: [AtomicU8; N],
    dependency_pins: [AtomicU32; N],
    next_incarnation: AtomicU64,
    next_contiguous_group_epoch: AtomicU64,
    active_owner_operations: AtomicU64,
    group_exit_state: AtomicU64,
    group_exit_epoch: AtomicU64,
    group_exit_owner_count: AtomicU64,
    group_exit_owners: [AtomicU32; N],
    group_exit_retained_count: AtomicU64,
    /// Owner operations a group-exit fence has refused. A caller that samples
    /// it around a refused operation can tell this effect-free refusal, which
    /// ends with the exit, from a revoked authority.
    owner_fence_refusals: AtomicU64,
}

struct ResOwnerOperationGuard<'a, const N: usize> {
    table: &'a ResTable<N>,
}

impl<const N: usize> Drop for ResOwnerOperationGuard<'_, N> {
    fn drop(&mut self) {
        self.table
            .active_owner_operations
            .fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReservedResourceV1 {
    idx: usize,
    original_slot: u64,
    original_meta: u64,
    incarnation: u64,
    released_meta: u64,
    action: ResGroupExitTerminalAction,
    dependency_count_before: u32,
    dependency_count_after: u32,
}

/// Exact dependency inventory admitted into one group-exit reservation.
///
/// The reservation may lock a resource while mapping dependencies remain
/// live, but only when the caller proves the complete pre-lock count and the
/// exact authority incarnation. `terminal_count` binds the post-descriptor-
/// invalidation state that must exist before the RES terminal write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResGroupExitDependencyWitnessV1 {
    pub(crate) res: ResId,
    pub(crate) authority: ResAuthoritySnapshotV1,
    pub(crate) armed_count: u32,
    pub(crate) terminal_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResGroupExitTerminalAction {
    Release,
    RetainLocked,
}

#[derive(Clone, Copy)]
enum ResGroupExitReservationPolicy<'a> {
    LegacyAllOwnersRetire {
        canonical_owners: &'a [u32],
    },
    RootMembers {
        canonical_root_members: &'a [u32],
        canonical_retiring_members: &'a [u32],
    },
}

impl<'a> ResGroupExitReservationPolicy<'a> {
    fn fence_owners(self) -> &'a [u32] {
        match self {
            Self::LegacyAllOwnersRetire { canonical_owners } => canonical_owners,
            Self::RootMembers {
                canonical_root_members,
                ..
            } => canonical_root_members,
        }
    }

    fn default_action_for_owner(self, owner: u32) -> Option<ResGroupExitTerminalAction> {
        match self {
            Self::LegacyAllOwnersRetire { canonical_owners } => canonical_owners
                .binary_search(&owner)
                .ok()
                .map(|_| ResGroupExitTerminalAction::Release),
            Self::RootMembers {
                canonical_root_members,
                canonical_retiring_members,
            } => canonical_root_members.binary_search(&owner).ok().map(|_| {
                if canonical_retiring_members.binary_search(&owner).is_ok() {
                    ResGroupExitTerminalAction::Release
                } else {
                    ResGroupExitTerminalAction::RetainLocked
                }
            }),
        }
    }

    fn active_replay_is_allowed(self) -> bool {
        matches!(self, Self::LegacyAllOwnersRetire { .. })
    }

    fn default_retain_witness_is_idempotent(self, owner: u32) -> bool {
        matches!(self, Self::RootMembers { .. })
            && self.default_action_for_owner(owner)
                == Some(ResGroupExitTerminalAction::RetainLocked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResGroupExitResourceWitness {
    pub res: ResId,
    pub owner: u32,
    pub generation: u16,
    pub action: ResGroupExitTerminalAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResGroupExitReservationError {
    InvalidOwnerSet,
    InvalidWitnessSet,
    Capacity,
    EpochExhausted,
    GenerationExhausted,
    Busy,
    DependencyPinned,
    Race,
}

pub enum ResGroupExitReservationBegin<'a, const N: usize> {
    Owner(ResGroupExitReservation<'a, N>),
    Replay(ResGroupExitReservationReplay),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResGroupExitReservationReplay {
    epoch: u64,
    owner_count: usize,
}

impl ResGroupExitReservationReplay {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn owner_count(&self) -> usize {
        self.owner_count
    }
}

pub struct ResGroupExitReservation<'a, const N: usize> {
    table: &'a ResTable<N>,
    epoch: u64,
    resources: Vec<ReservedResourceV1>,
    terminal: bool,
}

impl<'a, const N: usize> ResGroupExitReservation<'a, N> {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn resource_count(&self) -> usize {
        self.resources.len()
    }

    pub fn release_count(&self) -> usize {
        self.resources
            .iter()
            .filter(|resource| resource.action == ResGroupExitTerminalAction::Release)
            .count()
    }

    pub fn retained_count(&self) -> usize {
        self.resources
            .iter()
            .filter(|resource| resource.action == ResGroupExitTerminalAction::RetainLocked)
            .count()
    }

    /// Compare a canonical observed terminal-action inventory with the exact
    /// pre-lock journal. This performs no allocation and never consults the
    /// live slots, whose owner fields are intentionally hidden while locked.
    pub fn matches_observed(&self, canonical_observed: &[ResGroupExitResourceWitness]) -> bool {
        if canonical_observed.len() != self.resources.len()
            || !ResTable::<N>::witness_set_is_canonical(canonical_observed, false)
        {
            return false;
        }
        self.resources
            .iter()
            .zip(canonical_observed)
            .all(|(reserved, observed)| {
                let (res, owner) = ResTable::<N>::decode_slot(reserved.original_slot);
                let (generation, _, _) = ResTable::<N>::decode_meta(reserved.original_meta);
                *observed
                    == (ResGroupExitResourceWitness {
                        res,
                        owner,
                        generation,
                        action: reserved.action,
                    })
            })
    }

    /// Verify only the resource witnesses required by a higher-level mapping
    /// plan. The group-exit reservation intentionally owns every resource of
    /// every exiting owner, while ProcMem inventories only backing resources;
    /// subset validation keeps those scopes distinct without weakening exact
    /// identity checks for the required entries.
    pub fn contains_required_witnesses(
        &self,
        canonical_required: &[ResGroupExitResourceWitness],
    ) -> bool {
        if !ResTable::<N>::witness_set_is_canonical(canonical_required, false) {
            return false;
        }
        canonical_required.iter().all(|required| {
            let Ok(index) = self
                .resources
                .binary_search_by_key(&required.res.0, |reserved| {
                    ResTable::<N>::decode_slot(reserved.original_slot).0.0
                })
            else {
                return false;
            };
            let reserved = &self.resources[index];
            let (res, owner) = ResTable::<N>::decode_slot(reserved.original_slot);
            let (generation, _, _) = ResTable::<N>::decode_meta(reserved.original_meta);
            *required
                == (ResGroupExitResourceWitness {
                    res,
                    owner,
                    generation,
                    action: reserved.action,
                })
        })
    }

    /// A matching numeric journal from another table is not this authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn belongs_to_table(&self, table: &ResTable<N>) -> bool {
        core::ptr::eq(self.table, table)
    }

    /// Bind a lifetime owner's terminal action to the complete pre-lock
    /// authority and dependency counts, including the noncycling incarnation.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn matches_dependency_action_exact(
        &self,
        resource: ResId,
        authority: ResAuthoritySnapshotV1,
        action: ResGroupExitTerminalAction,
        armed_count: u32,
        terminal_count: u32,
    ) -> bool {
        let Ok(index) = self
            .resources
            .binary_search_by_key(&resource.0, |reserved| {
                ResTable::<N>::decode_slot(reserved.original_slot).0.0
            })
        else {
            return false;
        };
        let reserved = &self.resources[index];
        reserved.original_slot == ResTable::<N>::encode_slot(resource, authority.meta.owner)
            && reserved.original_meta
                == ResTable::<N>::encode_meta(
                    authority.meta.generation,
                    authority.meta.key_id,
                    authority.meta.expiry,
                )
            && reserved.incarnation == authority.incarnation
            && authority.incarnation != 0
            && reserved.action == action
            && reserved.dependency_count_before == armed_count
            && reserved.dependency_count_after == terminal_count
            && self.table.slots[reserved.idx].load(Ordering::Acquire)
                == ResTable::<N>::encode_slot(resource, OWNER_LOCKED)
            && self.table.meta[reserved.idx].load(Ordering::Acquire) == reserved.original_meta
            && self.table.incarnations[reserved.idx].load(Ordering::Acquire) == reserved.incarnation
    }

    /// Prove that the pre-lock journal owns an exact resource release for one
    /// generation-tagged PID. Live slots intentionally expose OWNER_LOCKED
    /// while this reservation is armed, so terminal consumers must consult
    /// this immutable journal instead of `owner_of`.
    pub fn contains_release_for_owner(&self, res: ResId, owner: u32) -> bool {
        let Ok(index) = self.resources.binary_search_by_key(&res.0, |reserved| {
            ResTable::<N>::decode_slot(reserved.original_slot).0.0
        }) else {
            return false;
        };
        let reserved = &self.resources[index];
        let (reserved_res, reserved_owner) = ResTable::<N>::decode_slot(reserved.original_slot);
        reserved_res == res
            && reserved_owner == owner
            && reserved.action == ResGroupExitTerminalAction::Release
    }

    fn apply_release_writes(&self, keep_releases_locked: bool) {
        for reserved in &self.resources {
            if self.table.dependency_pins[reserved.idx].load(Ordering::Acquire)
                != reserved.dependency_count_after
            {
                res_group_exit_terminal_fail_stop();
            }
            match reserved.action {
                ResGroupExitTerminalAction::Release => {
                    let (res, _) = ResTable::<N>::decode_slot(reserved.original_slot);
                    self.table.meta[reserved.idx].store(reserved.released_meta, Ordering::Release);
                    let owner = if keep_releases_locked {
                        OWNER_LOCKED
                    } else {
                        0
                    };
                    self.table.slots[reserved.idx]
                        .store(ResTable::<N>::encode_slot(res, owner), Ordering::Release);
                }
                ResGroupExitTerminalAction::RetainLocked => {
                    self.table.meta[reserved.idx].store(reserved.original_meta, Ordering::Release);
                    self.table.slots[reserved.idx].store(reserved.original_slot, Ordering::Release);
                }
            }
        }
    }

    fn committed_receipt(&self) -> ResGroupExitCommitted {
        ResGroupExitCommitted {
            epoch: self.epoch,
            released: self.release_count(),
            retained: self.retained_count(),
        }
    }

    /// Complete a normal exact release while the caller remains before every
    /// no-return execution frontier. The journal is destroyed on the current
    /// executor only because this composition path is still reversible.
    pub fn commit_release_for_reversible_release(mut self) -> ResGroupExitCommitted {
        let committed = self.committed_receipt();
        self.apply_release_writes(false);
        self.terminal = true;
        self.table.clear_group_exit_fence();
        committed
    }

    /// Perform only the allocation-free terminal writes and transfer the heap
    /// journal into explicit replacement-executor custody.
    #[allow(
        dead_code,
        reason = "consumed by the upcoming TerminalCommitFrame no-return suffix"
    )]
    pub(crate) fn commit_release_terminal_infallible(
        self,
    ) -> ResGroupExitTerminalCommittedV1<'a, N> {
        let mut reservation = core::mem::ManuallyDrop::new(self);
        let receipt = reservation.committed_receipt();
        // Physical returns are still deferred to the replacement executor.
        // Bump generations now, but keep released slots unclaimable until
        // that consumer completes the exact post-effect cleanup.
        reservation.apply_release_writes(true);
        reservation.terminal = true;
        reservation.table.clear_group_exit_fence();
        // SAFETY: `reservation` is ManuallyDrop and this is the unique move of
        // the pre-frontier journal into replacement-executor custody.
        let resources = unsafe { core::ptr::read(&reservation.resources) };
        ResGroupExitTerminalCommittedV1 {
            _table: reservation.table,
            resources: Some(resources),
            receipt,
            released: false,
        }
    }

    pub fn commit_rotate(
        mut self,
        key_id: u8,
        expiry: u32,
    ) -> Result<ResGroupExitRotated, ResGroupExitReservationError> {
        if self.resources.iter().any(|reserved| {
            reserved.action == ResGroupExitTerminalAction::Release
                && ResTable::<N>::next_live_generation(
                    ResTable::<N>::decode_meta(reserved.original_meta).0,
                )
                .is_none()
        }) {
            return Err(ResGroupExitReservationError::GenerationExhausted);
        }
        for reserved in &self.resources {
            match reserved.action {
                ResGroupExitTerminalAction::Release => {
                    let (generation, _, _) = ResTable::<N>::decode_meta(reserved.original_meta);
                    let bumped = ResTable::<N>::next_live_generation(generation)
                        .expect("rotation precheck must seal a live successor generation");
                    self.table.meta[reserved.idx].store(
                        ResTable::<N>::encode_meta(bumped, key_id, expiry),
                        Ordering::Release,
                    );
                    self.table.slots[reserved.idx].store(reserved.original_slot, Ordering::Release);
                }
                ResGroupExitTerminalAction::RetainLocked => {
                    self.table.meta[reserved.idx].store(reserved.original_meta, Ordering::Release);
                    self.table.slots[reserved.idx].store(reserved.original_slot, Ordering::Release);
                }
            }
        }
        let rotated = ResGroupExitRotated {
            epoch: self.epoch,
            rotated: self.release_count(),
        };
        self.terminal = true;
        self.table.clear_group_exit_fence();
        Ok(rotated)
    }

    pub fn abort(mut self) {
        self.restore();
    }

    fn restore(&mut self) {
        if self.terminal {
            return;
        }
        for reserved in self.resources.iter().rev() {
            if self.table.dependency_pins[reserved.idx].load(Ordering::Acquire)
                != reserved.dependency_count_before
            {
                res_group_exit_terminal_fail_stop();
            }
            self.table.meta[reserved.idx].store(reserved.original_meta, Ordering::Release);
            self.table.slots[reserved.idx].store(reserved.original_slot, Ordering::Release);
        }
        self.terminal = true;
        self.table.clear_group_exit_fence();
    }
}

impl<const N: usize> Drop for ResGroupExitReservation<'_, N> {
    fn drop(&mut self) {
        self.restore();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResGroupExitCommitted {
    pub epoch: u64,
    pub released: usize,
    pub retained: usize,
}

/// Heap-backed RES journal retained after the irreversible ownership writes.
/// Generic Drop is a contract violation: completion requires replacement
/// cleanup or the exact closed-image physical-return receipt.
#[must_use = "retain committed RES custody until physical cleanup completes"]
pub(crate) struct ResGroupExitTerminalCommittedV1<'a, const N: usize> {
    _table: &'a ResTable<N>,
    resources: Option<Vec<ReservedResourceV1>>,
    receipt: ResGroupExitCommitted,
    released: bool,
}

/// Every released row is free again; the pages behind them are still reserved.
///
/// A page goes back to its allocator only through an owner of this value.
/// Once the allocator has it, another processor may take it at once and claim
/// its row, and a row that is still locked then looks like a second owner.
/// Generic Drop is a contract violation: the pages have not gone back yet.
#[must_use = "return the pages whose rows were freed, then finish"]
#[allow(
    dead_code,
    reason = "the architecture executors that return pages are absent from the host lifecycle-core library"
)]
pub(crate) struct ResGroupExitRowsFreedV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    receipt: ResGroupExitCommitted,
    finished: bool,
}

impl<'a, const N: usize> ResGroupExitTerminalCommittedV1<'a, N> {
    fn released_inventory_is_exact(&self) -> bool {
        !self.released
            && self.resources.as_ref().is_some_and(|resources| {
                resources
                    .iter()
                    .filter(|entry| entry.action == ResGroupExitTerminalAction::Release)
                    .all(|reserved| {
                        let res = ResTable::<N>::decode_slot(reserved.original_slot).0;
                        self._table.slots[reserved.idx].load(Ordering::Acquire)
                            == ResTable::<N>::encode_slot(res, OWNER_LOCKED)
                            && self._table.meta[reserved.idx].load(Ordering::Acquire)
                                == reserved.released_meta
                            && reserved.incarnation != 0
                            && self._table.incarnations[reserved.idx].load(Ordering::Acquire)
                                == reserved.incarnation
                            && self._table.dependency_pins[reserved.idx].load(Ordering::Acquire)
                                == 0
                    })
            })
    }

    /// Validate before any physical return, while every released identity is
    /// still locked. Equal numeric epochs from a different table are invalid.
    pub(crate) fn matches_reclaim_context(&self, table: &ResTable<N>, epoch: u64) -> bool {
        epoch != 0
            && self.receipt.epoch == epoch
            && core::ptr::eq(self._table, table)
            && self.released_inventory_is_exact()
    }

    /// Free every released row while its page is still reserved for return.
    /// The caller has completed every physical effect on those pages and has
    /// checked this exact context; only the return itself is left.
    #[allow(
        dead_code,
        reason = "the architecture executors that return pages are absent from the host lifecycle-core library"
    )]
    pub(crate) fn free_rows_before_page_return(
        self,
        table: &ResTable<N>,
        epoch: u64,
    ) -> ResGroupExitRowsFreedV1<'a, N> {
        if !self.matches_reclaim_context(table, epoch) {
            core::mem::forget(self);
            res_group_exit_terminal_fail_stop();
        }
        let table = self._table;
        ResGroupExitRowsFreedV1 {
            table,
            receipt: self.complete_after_cleanup(),
            finished: false,
        }
    }

    fn complete_after_cleanup(mut self) -> ResGroupExitCommitted {
        // Validate every delayed release before publishing one tombstone.
        // Retained/transferred owners are already live; never rewrite them.
        if !self.released_inventory_is_exact() {
            core::mem::forget(self);
            res_group_exit_terminal_fail_stop();
        }
        let resources = self
            .resources
            .as_ref()
            .unwrap_or_else(|| res_group_exit_terminal_fail_stop());
        for reserved in resources
            .iter()
            .filter(|entry| entry.action == ResGroupExitTerminalAction::Release)
        {
            let res = ResTable::<N>::decode_slot(reserved.original_slot).0;
            if self._table.slots[reserved.idx]
                .compare_exchange(
                    ResTable::<N>::encode_slot(res, OWNER_LOCKED),
                    ResTable::<N>::encode_slot(res, 0),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                core::mem::forget(self);
                res_group_exit_terminal_fail_stop();
            }
        }
        self.resources.take();
        self.released = true;
        self.receipt
    }
}

#[allow(
    dead_code,
    reason = "the architecture executors that return pages are absent from the host lifecycle-core library"
)]
impl<const N: usize> ResGroupExitRowsFreedV1<'_, N> {
    /// The rows themselves may already belong to someone else, so only the
    /// table and the exit they were freed by still identify this owner.
    pub(crate) fn matches_reclaim_context(&self, table: &ResTable<N>, epoch: u64) -> bool {
        epoch != 0
            && !self.finished
            && self.receipt.epoch == epoch
            && core::ptr::eq(self.table, table)
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl ResGroupExitRowsFreedV1<'static, RES_TABLE_SIZE> {
    pub(crate) fn finish_after_closed_image_reclaim(
        mut self,
        returned: crate::arch::aarch64::paging::ClosedImagePhysicalReclaimCompletedV1,
    ) -> ResGroupExitCommitted {
        if !returned.matches_exact(self.table, self.receipt.epoch) {
            res_group_exit_terminal_fail_stop();
        }
        self.finished = true;
        self.receipt
    }
}

#[cfg(test)]
impl<const N: usize> ResGroupExitRowsFreedV1<'_, N> {
    /// The kernel finishes with the receipt of its page return, which only
    /// its own page pools can make.
    pub(crate) fn finish_for_test(mut self) -> ResGroupExitCommitted {
        self.finished = true;
        self.receipt
    }
}

impl<const N: usize> Drop for ResGroupExitRowsFreedV1<'_, N> {
    fn drop(&mut self) {
        if !self.finished {
            res_group_exit_terminal_fail_stop();
        }
    }
}

impl<const N: usize> Drop for ResGroupExitTerminalCommittedV1<'_, N> {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if let Some(resources) = self.resources.take() {
            core::mem::forget(resources);
        }
        res_group_exit_terminal_fail_stop();
    }
}

#[cold]
#[track_caller]
fn res_group_exit_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("RES group-exit terminal cleanup invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::ResGroupExitTerminal,
        &[],
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResGroupExitRotated {
    pub epoch: u64,
    pub rotated: usize,
}

/// Read-only custody over one exact live RES identity.
///
/// The owner slot is held at `OWNER_LOCKED`, which excludes every ordinary
/// RES writer, while the owner-operation guard excludes group-exit fencing.
/// This pin intentionally exposes no release, transfer, rotation, expiry, or
/// successor-generation authority. Callers enter through `pin_authority`,
/// which also validates the resource incarnation.
#[must_use = "exact RES metadata must remain pinned for the complete coupled operation"]
pub(crate) struct ResOwnerReadPinV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    idx: usize,
    original_slot: u64,
    locked_slot: u64,
    raw_meta: u64,
    incarnation: u64,
    meta: ResMeta,
    _owner_operation: ResOwnerOperationGuard<'a, N>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const N: usize> ResOwnerReadPinV1<'_, N> {
    /// Confirm that this owner is the exact live lock for the supplied RES
    /// identity. This is observation only; it cannot release, transfer, rotate,
    /// or mint another owner. The locked live slot is checked as well as the
    /// immutable pre-lock journal so callers never accept a detached snapshot.
    fn matches_exact(&self, res: ResId, expected: ResMeta) -> bool {
        let (original_res, original_owner) = ResTable::<N>::decode_slot(self.original_slot);
        original_res == res
            && original_owner == expected.owner
            && self.meta == expected
            && self.table.slots[self.idx].load(Ordering::Acquire) == self.locked_slot
            && self.table.meta[self.idx].load(Ordering::Acquire) == self.raw_meta
            && self.incarnation != 0
            && self.table.incarnations[self.idx].load(Ordering::Acquire) == self.incarnation
    }

    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without architecture revoke/grant adapters"
    )]
    pub(crate) fn matches_authority_exact(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> bool {
        self.incarnation == expected.incarnation && self.matches_exact(res, expected.meta)
    }

    /// Project only the immutable metadata sealed by this pin.
    #[cfg(test)]
    fn meta(&self) -> ResMeta {
        self.meta
    }
}

impl<const N: usize> Drop for ResOwnerReadPinV1<'_, N> {
    fn drop(&mut self) {
        if self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta {
            res_owner_read_pin_fail_stop();
        }
        if self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation {
            res_owner_read_pin_fail_stop();
        }
        if self.table.slots[self.idx]
            .compare_exchange(
                self.locked_slot,
                self.original_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            res_owner_read_pin_fail_stop();
        }
    }
}

#[cold]
#[track_caller]
fn res_owner_read_pin_fail_stop() -> ! {
    #[cfg(test)]
    panic!("exact RES read-pin custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::ResOwnerReadPin,
        &[],
    );
}

pub struct ResGenerationGuard<'a, const N: usize> {
    table: &'a ResTable<N>,
    idx: usize,
    original_slot: u64,
    meta: ResMeta,
    incarnation: u64,
    transfer_successor_pid: Option<u32>,
    owner_operation: Option<ResOwnerOperationGuard<'a, N>>,
    committed: bool,
}

/// Keeps the RES owner-operation admission closed after an exact transfer has
/// been published, allowing a coupled consumer binding to publish its owner
/// before either group-exit fence can observe a half-committed relationship.
#[must_use = "committed RES transfer custody must cover coupled owner publication"]
pub struct ResCommittedTransferGuard<'a, const N: usize> {
    _owner_operation: ResOwnerOperationGuard<'a, N>,
}

/// Keeps owner-operation admission closed after an exact release until the
/// coupled resident CapSlot has been removed. This excludes group-exit seal
/// from observing the RES tombstone while the old capability is still live.
#[must_use = "committed RES release custody must cover coupled capability removal"]
pub struct ResCommittedReleaseGuard<'a, const N: usize> {
    table: &'a ResTable<N>,
    idx: usize,
    locked_slot: u64,
    tombstone_slot: u64,
    released_meta: u64,
    incarnation: u64,
    _owner_operation: ResOwnerOperationGuard<'a, N>,
}

impl<const N: usize> Drop for ResCommittedReleaseGuard<'_, N> {
    fn drop(&mut self) {
        if self.table.slots[self.idx].load(Ordering::Acquire) != self.locked_slot
            || self.table.meta[self.idx].load(Ordering::Acquire) != self.released_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
        {
            res_group_exit_terminal_fail_stop();
        }
        if self.table.slots[self.idx]
            .compare_exchange(
                self.locked_slot,
                self.tombstone_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            res_group_exit_terminal_fail_stop();
        }
    }
}

impl<'a, const N: usize> ResGenerationGuard<'a, N> {
    pub fn meta(&self) -> ResMeta {
        self.meta
    }

    /// Confirm that this guard still owns the exact live lock for one RES
    /// identity and metadata generation.
    ///
    /// Comparing only [`Self::meta`] is insufficient because two resources
    /// may legitimately share the same owner/generation/key/expiry tuple.
    /// Authority witnesses must bind the locked slot's RES ID as well as its
    /// immutable metadata before treating this guard as their linearization
    /// point.
    pub fn matches_exact(&self, res: ResId, expected: ResMeta) -> bool {
        let (original_res, original_owner) = ResTable::<N>::decode_slot(self.original_slot);
        let (generation, key_id, expiry) =
            ResTable::<N>::decode_meta(self.table.meta[self.idx].load(Ordering::Acquire));
        original_res == res
            && original_owner == expected.owner
            && self.meta == expected
            && self.table.slots[self.idx].load(Ordering::Acquire)
                == ResTable::<N>::encode_slot(res, OWNER_LOCKED)
            && generation == expected.generation
            && key_id == expected.key_id
            && expiry == expected.expiry
            && self.incarnation != 0
            && self.table.incarnations[self.idx].load(Ordering::Acquire) == self.incarnation
    }

    /// Bind a coupled publication to this exact resource incarnation and its
    /// predeclared successor.  This prevents an internal caller from
    /// accidentally pairing a prepared CapSlot for one transfer with a valid
    /// generation guard belonging to another resource or destination.
    pub(crate) fn matches_authority_exact(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> bool {
        self.incarnation == expected.incarnation && self.matches_exact(res, expected.meta)
    }

    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without architecture revoke/grant adapters"
    )]
    pub(crate) fn matches_authority_transfer_exact(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
        successor_pid: u32,
    ) -> bool {
        self.transfer_successor_pid == Some(successor_pid)
            && self.matches_authority_exact(res, expected)
    }

    pub fn commit_release(self) {
        drop(self.commit_release_with_custody());
    }

    pub fn commit_release_with_custody(mut self) -> ResCommittedReleaseGuard<'a, N> {
        let bumped = ResTable::<N>::released_generation(self.meta.generation)
            .expect("generation reservation must seal a releasable generation");
        let released_meta = ResTable::<N>::encode_meta(bumped, self.meta.key_id, self.meta.expiry);
        self.table.meta[self.idx].store(released_meta, Ordering::Release);
        let (res, _) = ResTable::<N>::decode_slot(self.original_slot);
        let locked_slot = ResTable::<N>::encode_slot(res, OWNER_LOCKED);
        let tombstone_slot = ResTable::<N>::encode_slot(res, 0);
        self.committed = true;
        ResCommittedReleaseGuard {
            table: self.table,
            idx: self.idx,
            locked_slot,
            tombstone_slot,
            released_meta,
            incarnation: self.incarnation,
            _owner_operation: self
                .owner_operation
                .take()
                .unwrap_or_else(|| res_group_exit_terminal_fail_stop()),
        }
    }

    /// Rotate one exact resource generation, permanently retiring the slot if
    /// no further live generation exists.
    ///
    /// Unlike a separate `rotate_meta` followed by `release`, exhaustion is
    /// resolved while the original slot remains locked. This closes the ABA
    /// window in Kernel-minted lease protocols: no observer can retain the
    /// last live token after the syscall reports nonwrapping exhaustion.
    pub fn commit_rotation_or_retire_exhausted(
        mut self,
        key_id: u8,
        expiry: u32,
    ) -> Result<ResMeta, ResTableError> {
        let (res, owner) = ResTable::<N>::decode_slot(self.original_slot);
        let Some(generation) = ResTable::<N>::next_live_generation(self.meta.generation) else {
            self.table.meta[self.idx].store(
                ResTable::<N>::encode_meta(0, self.meta.key_id, self.meta.expiry),
                Ordering::Release,
            );
            self.table.slots[self.idx].store(ResTable::<N>::encode_slot(res, 0), Ordering::Release);
            self.committed = true;
            return Err(ResTableError::GenerationExhausted);
        };
        self.table.meta[self.idx].store(
            ResTable::<N>::encode_meta(generation, key_id, expiry),
            Ordering::Release,
        );
        self.table.slots[self.idx].store(ResTable::<N>::encode_slot(res, owner), Ordering::Release);
        self.committed = true;
        Ok(ResMeta {
            owner,
            generation,
            key_id,
            expiry,
        })
    }

    /// Commit an exact-generation ownership transfer after a caller has
    /// completed every other fallible step in a cross-domain publication.
    /// The slot remains OWNER_LOCKED and the owner-operation admission stays
    /// active until this infallible suffix, so group-exit cannot interleave a
    /// partial RES/consumer binding update.
    pub fn commit_transfer(mut self) -> ResCommittedTransferGuard<'a, N> {
        let successor_pid = self
            .transfer_successor_pid
            .take()
            .unwrap_or_else(|| res_group_exit_terminal_fail_stop());
        let (res, _) = ResTable::<N>::decode_slot(self.original_slot);
        self.table.slots[self.idx].store(
            ResTable::<N>::encode_slot(res, successor_pid),
            Ordering::Release,
        );
        self.committed = true;
        ResCommittedTransferGuard {
            _owner_operation: self
                .owner_operation
                .take()
                .unwrap_or_else(|| res_group_exit_terminal_fail_stop()),
        }
    }
}

impl<const N: usize> Drop for ResGenerationGuard<'_, N> {
    fn drop(&mut self) {
        if !self.committed {
            self.table.slots[self.idx].store(self.original_slot, Ordering::Release);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimError {
    /// The resource is already owned by another PID (the value holds that PID).
    Conflict(u32),
    /// Table has no free slots for this resource.
    TableFull,
    /// A group exit elsewhere keeps the table closed for a moment, or the
    /// claimant itself is exiting. The resource was not even looked at, so this
    /// says nothing about its owner: nothing changed, and the caller may ask
    /// again.
    Fenced,
}

/// Failure to acquire an identity that must already exist in the typed
/// hardware inventory.
///
/// Unlike [`ClaimError`], this error has no insertion/full-table outcome:
/// [`ResTable::claim_existing_with_publication_custody`] never creates a slot
/// and never recycles a colliding tombstone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "the host lifecycle-core target omits architecture generic-claim adapters"
)]
pub(crate) enum ClaimExistingErrorV1 {
    /// No exact pre-registered resource identity existed at the linearization
    /// point of the probe.
    NotFound,
    /// The exact identity belongs to another published owner.
    Conflict(u32),
    /// The exact identity exists but cannot be acquired without racing an
    /// in-flight lifecycle transition or violating its incarnation contract.
    Unavailable,
}

/// Exact ownership outcome of one successful resource-table claim.
///
/// Callers must use this disposition when a later publication step fails:
/// only a resource acquired by this operation may be released during
/// rollback. An idempotent claim of an already-owned resource is shared
/// caller custody and must remain owned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimDispositionV1 {
    NewlyAcquired,
    AlreadyOwnedByCaller,
}

/// Resource-local lifetime dependency on one exact RES incarnation.
///
/// Unlike [`ResOwnerReadPinV1`], this pin leaves the published owner visible and
/// does not retain the table-wide owner-operation guard.  Only writers of this
/// exact slot (including group-exit reservation) are excluded.  DMA uses this
/// to keep backing pages owned and non-recyclable for the complete device
/// mapping lifetime without blocking unrelated owners or resources.
#[must_use = "exact RES dependency must remain live for the dependent object lifetime"]
#[allow(
    dead_code,
    reason = "shared RES source is also compiled without the kernel DMA lifetime owner"
)]
pub(crate) struct ResDependencyPinV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    res: ResId,
    idx: usize,
    raw_meta: u64,
    incarnation: u64,
    owner: u32,
    active: bool,
}

#[allow(
    dead_code,
    reason = "shared RES source is also compiled without the kernel DMA lifetime owner"
)]
impl<'a, const N: usize> ResDependencyPinV1<'a, N> {
    /// Census only the dependency actually held by this linear owner.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn sole_release_dependency_exact(&self) -> Option<ResGroupExitDependencyWitnessV1> {
        let authority = self.table.authority_snapshot_of(self.res)?;
        (self.matches_authority_exact(self.res, authority)
            && self.table.dependency_pins[self.idx].load(Ordering::Acquire) == 1)
            .then_some(ResGroupExitDependencyWitnessV1 {
                res: self.res,
                authority,
                armed_count: 1,
                terminal_count: 0,
            })
    }

    /// The retained reservation, not an observation of a locked public slot,
    /// authorizes dependency-only retirement. RES release remains its job.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn sole_release_reservation_matches_exact(
        &self,
        reservation: &ResGroupExitReservation<'_, N>,
    ) -> bool {
        let (generation, key_id, expiry) = ResTable::<N>::decode_meta(self.raw_meta);
        self.active
            && reservation.belongs_to_table(self.table)
            && self.table.dependency_pins[self.idx].load(Ordering::Acquire) == 1
            && reservation.matches_dependency_action_exact(
                self.res,
                ResAuthoritySnapshotV1 {
                    meta: ResMeta {
                        owner: self.owner,
                        generation,
                        key_id,
                        expiry,
                    },
                    incarnation: self.incarnation,
                },
                ResGroupExitTerminalAction::Release,
                1,
                0,
            )
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retire_dependency_in_group_infallible(
        mut self,
        reservation: &ResGroupExitReservation<'_, N>,
    ) {
        if !self.sole_release_reservation_matches_exact(reservation)
            || self.table.dependency_pins[self.idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            // Do not let unwinding drop an owner whose exact terminal failed.
            self.active = false;
            res_dependency_pin_fail_stop();
        }
        self.active = false;
    }

    pub(crate) fn belongs_to_table(&self, table: &ResTable<N>) -> bool {
        core::ptr::eq(self.table, table)
    }

    /// Reserve a RAM backing mutation while retaining its sole dependency.
    /// Extra mapping/delegation/DMA dependencies still reject the operation.
    /// Only the linear pin owner can select this path; ordinary RES mutation
    /// continues to require zero dependencies.
    pub(crate) fn reserve_ram_backing_mutation_exact(
        &mut self,
        resource: ResId,
        expected: ResAuthoritySnapshotV1,
        successor: Option<u32>,
    ) -> Result<ResRamBackingMutationV1<'_, 'a, N>, ResTableError> {
        let guard = self.lock_row_of_sole_dependency_exact(resource, expected, successor)?;
        Ok(ResRamBackingMutationV1 { pin: self, guard })
    }

    /// Lock the row of a page only this pin still depends on. Dropping the
    /// lock puts the row back as it was; the pin is not touched.
    pub(crate) fn lock_row_of_sole_dependency_exact(
        &self,
        resource: ResId,
        expected: ResAuthoritySnapshotV1,
        successor: Option<u32>,
    ) -> Result<ResGenerationGuard<'a, N>, ResTableError> {
        if resource.ty() != 0
            || resource.payload() == 0
            || expected.meta.owner == 0
            || expected.meta.owner == OWNER_LOCKED
            || successor.is_some_and(|pid| pid == 0 || pid == OWNER_LOCKED)
            || !self.matches_authority_exact(resource, expected)
        {
            return Err(ResTableError::OwnerMismatch);
        }
        if ResTable::<N>::released_generation(expected.meta.generation).is_none() {
            return Err(ResTableError::GenerationExhausted);
        }
        let owners = [
            expected.meta.owner,
            successor.unwrap_or(expected.meta.owner),
        ];
        let operation = self
            .table
            .begin_owner_operation(&owners)
            .map_err(|()| ResTableError::Locked)?;
        let original_slot = ResTable::<N>::encode_slot(resource, expected.meta.owner);
        let locked_slot = ResTable::<N>::encode_slot(resource, OWNER_LOCKED);
        if self.table.dependency_pins[self.idx].load(Ordering::Acquire) != 1 {
            return Err(ResTableError::DependencyPinned);
        }
        self.table.slots[self.idx]
            .compare_exchange(
                original_slot,
                locked_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ResTableError::Race)?;
        let guard = ResGenerationGuard {
            table: self.table,
            idx: self.idx,
            original_slot,
            meta: expected.meta,
            incarnation: expected.incarnation,
            transfer_successor_pid: successor,
            owner_operation: Some(operation),
            committed: false,
        };
        // The slot lock excludes new pins. Recheck everything after CAS; a
        // losing pin race must restore the unchanged owner through guard Drop.
        if self.table.dependency_pins[self.idx].load(Ordering::Acquire) != 1 {
            return Err(ResTableError::DependencyPinned);
        }
        if !guard.matches_authority_exact(resource, expected)
            || !self.matches_authority_exact(resource, expected)
        {
            return Err(ResTableError::Race);
        }
        Ok(guard)
    }

    /// End this dependency and the row it kept, in the lock taken with
    /// [`Self::lock_row_of_sole_dependency_exact`]. The page may go back to its
    /// allocator after this, not before.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn release_with_locked_row_infallible(mut self, row: ResGenerationGuard<'a, N>) {
        drop(
            ResRamBackingMutationV1 {
                pin: &mut self,
                guard: row,
            }
            .commit_release_with_custody(),
        );
    }

    /// Ordering key for a retained pin, never an authority receipt. Callers
    /// must still validate its exact live owner/incarnation before mutation.
    pub(crate) const fn resource_identity(&self) -> ResId {
        self.res
    }

    pub(crate) fn matches_authority_exact(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> bool {
        self.active
            && self.res == res
            && self.owner == expected.meta.owner
            && self.raw_meta
                == ResTable::<N>::encode_meta(
                    expected.meta.generation,
                    expected.meta.key_id,
                    expected.meta.expiry,
                )
            && self.incarnation == expected.incarnation
            && self.table.meta[self.idx].load(Ordering::Acquire) == self.raw_meta
            && self.table.incarnations[self.idx].load(Ordering::Acquire) == self.incarnation
            && ResTable::<N>::decode_slot(self.table.slots[self.idx].load(Ordering::Acquire)).0
                == self.res
    }

    /// Rebind this live dependency to the successor owner selected by an
    /// already-armed group-exit reservation. The slot must still be locked,
    /// and generation/key/expiry/incarnation remain byte-for-byte exact.
    /// No RES write is performed here.
    pub(crate) fn rebind_locked_owner_exact(
        &mut self,
        expected_res: ResId,
        expected: ResAuthoritySnapshotV1,
        successor_pid: u32,
    ) -> Result<ResAuthoritySnapshotV1, ResTableError> {
        if !self.active
            || self.res != expected_res
            || self.owner != expected.meta.owner
            || successor_pid == 0
            || successor_pid == OWNER_LOCKED
            || self.raw_meta
                != ResTable::<N>::encode_meta(
                    expected.meta.generation,
                    expected.meta.key_id,
                    expected.meta.expiry,
                )
            || self.incarnation != expected.incarnation
            || self.table.slots[self.idx].load(Ordering::Acquire)
                != ResTable::<N>::encode_slot(expected_res, OWNER_LOCKED)
            || self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
        {
            return Err(ResTableError::Race);
        }
        self.owner = successor_pid;
        Ok(ResAuthoritySnapshotV1 {
            meta: ResMeta {
                owner: successor_pid,
                ..expected.meta
            },
            incarnation: expected.incarnation,
        })
    }

    /// Consume the sole quarantine dependency and retire its exact RES
    /// incarnation without opening an unpinned/reusable window.
    ///
    /// This is intentionally narrower than ordinary `release`: it succeeds
    /// only for the exact resource/owner/meta/incarnation retained by this
    /// pin, only when this pin is the final dependency, and leaves the pin
    /// intact on every error. DMA map-outcome reconciliation uses it after a
    /// backend-specific receipt has proven the possible hardware mapping
    /// absent.
    pub(crate) fn release_owned_resource_exact(
        &mut self,
        expected_res: ResId,
        expected_owner: u32,
    ) -> Result<(), ResTableError> {
        if !self.active
            || self.res != expected_res
            || self.owner != expected_owner
            || expected_owner == 0
            || expected_owner == OWNER_LOCKED
        {
            return Err(ResTableError::OwnerMismatch);
        }
        let group_state = self.table.group_exit_state.load(Ordering::Acquire);
        if group_state == GROUP_EXIT_INSTALLING
            || (group_state == GROUP_EXIT_ACTIVE && self.table.owner_is_fenced(expected_owner))
        {
            return Err(ResTableError::Locked);
        }
        if self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
            || self.table.dependency_pins[self.idx].load(Ordering::Acquire) != 1
        {
            return Err(ResTableError::DependencyPinned);
        }
        let published_slot = self.table.slots[self.idx].load(Ordering::Acquire);
        if ResTable::<N>::decode_slot(published_slot) != (self.res, expected_owner) {
            return Err(ResTableError::Race);
        }
        let (generation, key_id, expiry) = ResTable::<N>::decode_meta(self.raw_meta);
        let bumped = ResTable::<N>::released_generation(generation)
            .ok_or(ResTableError::GenerationExhausted)?;
        let locked_slot = ResTable::<N>::encode_slot(self.res, OWNER_LOCKED);
        self.table.slots[self.idx]
            .compare_exchange(
                published_slot,
                locked_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ResTableError::Race)?;
        if self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
            || self.table.dependency_pins[self.idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.table.slots[self.idx].store(published_slot, Ordering::Release);
            return Err(ResTableError::Race);
        }
        self.table.meta[self.idx].store(
            ResTable::<N>::encode_meta(bumped, key_id, expiry),
            Ordering::Release,
        );
        self.table.slots[self.idx]
            .store(ResTable::<N>::encode_slot(self.res, 0), Ordering::Release);
        self.active = false;
        Ok(())
    }
}

impl<const N: usize> Drop for ResDependencyPinV1<'_, N> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
            || ResTable::<N>::decode_slot(self.table.slots[self.idx].load(Ordering::Acquire)).0
                != self.res
            || self.table.dependency_pins[self.idx]
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    count.checked_sub(1)
                })
                .is_err()
        {
            res_dependency_pin_fail_stop();
        }
        self.active = false;
    }
}

/// RAM backing remains pinned throughout preparation and rollback. This owner
/// cannot expose a generic generation guard or discard its backing dependency.
#[must_use = "RAM backing mutation must remain coupled to the backing and CapSlot owners"]
pub(crate) struct ResRamBackingMutationV1<'pin, 'a, const N: usize> {
    pin: &'pin mut ResDependencyPinV1<'a, N>,
    guard: ResGenerationGuard<'a, N>,
}

impl<'a, const N: usize> ResRamBackingMutationV1<'_, 'a, N> {
    pub(crate) fn matches_transfer_exact(
        &self,
        resource: ResId,
        expected: ResAuthoritySnapshotV1,
        successor: u32,
    ) -> bool {
        self.pin.matches_authority_exact(resource, expected)
            && self
                .guard
                .matches_authority_transfer_exact(resource, expected, successor)
            && self.pin.table.dependency_pins[self.pin.idx].load(Ordering::Acquire) == 1
    }

    pub(crate) fn commit_transfer(self) -> ResCommittedTransferGuard<'a, N> {
        let successor = self
            .guard
            .transfer_successor_pid
            .unwrap_or_else(|| res_dependency_pin_fail_stop());
        let expected = ResAuthoritySnapshotV1 {
            meta: self.guard.meta,
            incarnation: self.guard.incarnation,
        };
        if !self.matches_transfer_exact(self.pin.res, expected, successor) {
            res_dependency_pin_fail_stop();
        }
        self.pin
            .rebind_locked_owner_exact(self.pin.res, expected, successor)
            .unwrap_or_else(|_| res_dependency_pin_fail_stop());
        self.guard.commit_transfer()
    }

    /// Call only after backing-return preflight. RES stays locked after this
    /// suffix until the caller removes the CapSlot and completes the backing
    /// return under its independently held physical-reclaim authority.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn commit_release_with_custody(self) -> ResCommittedReleaseGuard<'a, N> {
        let expected = ResAuthoritySnapshotV1 {
            meta: self.guard.meta,
            incarnation: self.guard.incarnation,
        };
        if self.guard.transfer_successor_pid.is_some()
            || !self.guard.matches_authority_exact(self.pin.res, expected)
            || !self.pin.matches_authority_exact(self.pin.res, expected)
            || self.pin.table.dependency_pins[self.pin.idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            res_dependency_pin_fail_stop();
        }
        self.pin.active = false;
        self.guard.commit_release_with_custody()
    }
}

#[cold]
#[allow(
    dead_code,
    reason = "shared RES source is also compiled without the kernel DMA lifetime owner"
)]
#[track_caller]
fn res_dependency_pin_fail_stop() -> ! {
    #[cfg(test)]
    panic!("exact RES dependency-pin custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::ResDependencyPin,
        &[],
    );
}

/// Compact custody for one exact contiguous group of live PHYS_PAGE RES
/// authorities.
///
/// The owner retains only group geometry, one noncycling acquisition epoch,
/// and the digest of the canonical member tuples. Individual dependency
/// counts remain in [`ResTable`], so a 2,048-page extent does not require a
/// 2,048-token retained array. Acquisition increments every member under one
/// owner-operation guard; every failure and terminal release decrements the
/// completed prefix in reverse PFN order.
#[must_use = "contiguous PHYS_PAGE dependency custody must outlive every derived mapping"]
pub(crate) struct ResContiguousGroupDependencyPinV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    base: ResId,
    page_count: u32,
    exact_owner_full_pid: u32,
    group_authority_epoch: u64,
    group_authority_digest: abi::proof::Digest256,
    active: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const N: usize> ResContiguousGroupDependencyPinV1<'_, N> {
    pub(crate) const fn base(&self) -> ResId {
        self.base
    }

    pub(crate) const fn page_count(&self) -> u32 {
        self.page_count
    }

    pub(crate) const fn exact_owner_full_pid(&self) -> u32 {
        self.exact_owner_full_pid
    }

    pub(crate) const fn group_authority_epoch(&self) -> u64 {
        self.group_authority_epoch
    }

    #[cfg(test)]
    pub(crate) const fn group_authority_digest(&self) -> abi::proof::Digest256 {
        self.group_authority_digest
    }

    pub(crate) fn resident_exact(&self) -> bool {
        self.active
            && self
                .table
                .contiguous_group_authority_digest_exact(
                    self.base,
                    self.page_count,
                    self.exact_owner_full_pid,
                    self.group_authority_epoch,
                    |_| {},
                )
                .is_ok_and(|digest| digest == self.group_authority_digest)
    }

    /// Visit every canonical 24-byte authority tuple in ascending PFN order.
    ///
    /// The callback output is diagnostic input only until this method returns
    /// `true`; the final group-digest comparison is what seals the complete
    /// scan against the retained acquisition identity.
    pub(crate) fn for_each_authority_tuple_exact(&self, visit: impl FnMut([u8; 24])) -> bool {
        self.active
            && self
                .table
                .contiguous_group_authority_digest_exact(
                    self.base,
                    self.page_count,
                    self.exact_owner_full_pid,
                    self.group_authority_epoch,
                    visit,
                )
                .is_ok_and(|digest| digest == self.group_authority_digest)
    }

    fn release_hidden_in_place(&mut self) {
        if !self.active {
            return;
        }
        if self
            .table
            .release_contiguous_group_dependency_authority(
                self.base,
                self.page_count,
                self.exact_owner_full_pid,
                self.group_authority_epoch,
                self.group_authority_digest,
            )
            .is_err()
        {
            res_contiguous_group_dependency_pin_fail_stop();
        }
        self.active = false;
    }
}

impl<const N: usize> Drop for ResContiguousGroupDependencyPinV1<'_, N> {
    fn drop(&mut self) {
        self.release_hidden_in_place();
    }
}

/// Compact owner of a freshly claimed contiguous PHYS_PAGE RES group.
///
/// Unlike a borrowed dependency pin, this owner proves every member was
/// `NewlyAcquired` by the same operation. Drop retires each live RES
/// incarnation after removing its sole group dependency, then the enclosing
/// endpoint owner may return the corresponding physical allocation.
#[must_use = "fresh contiguous PHYS_PAGE authority must remain paired with its allocation owner"]
pub(crate) struct ResContiguousFreshGroupCustodyV1<'a, const N: usize> {
    group: ManuallyDrop<ResContiguousGroupDependencyPinV1<'a, N>>,
    terminal: bool,
}

impl<const N: usize> ResContiguousFreshGroupCustodyV1<'_, N> {
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn append_release_dependencies_exact(
        &self,
        output: &mut Vec<ResGroupExitDependencyWitnessV1>,
    ) -> bool {
        let start = output.len();
        if self.terminal
            || self.page_count() as usize > N
            || output.try_reserve(self.page_count() as usize).is_err()
        {
            return false;
        }
        let exact = self.for_each_authority_tuple_exact(|tuple| {
            let resource = ResId(u32::from_le_bytes(tuple[0..4].try_into().unwrap()));
            output.push(ResGroupExitDependencyWitnessV1 {
                res: resource,
                authority: ResAuthoritySnapshotV1 {
                    meta: ResMeta {
                        owner: u32::from_le_bytes(tuple[4..8].try_into().unwrap()),
                        generation: u16::from_le_bytes(tuple[8..10].try_into().unwrap()),
                        key_id: tuple[10],
                        expiry: u32::from_le_bytes(tuple[12..16].try_into().unwrap()),
                    },
                    incarnation: u64::from_le_bytes(tuple[16..24].try_into().unwrap()),
                },
                armed_count: 1,
                terminal_count: 0,
            });
        });
        if !exact {
            output.truncate(start);
        }
        exact
    }

    /// Rescan the acquisition digest through the actual locked journal.
    /// Callback output is usable only after the complete scan returns true.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn for_each_reserved_authority_tuple_exact(
        &self,
        reservation: &ResGroupExitReservation<'_, N>,
        mut visit: impl FnMut([u8; 24]),
    ) -> bool {
        let group = &self.group;
        if self.terminal
            || !group.active
            || !reservation.belongs_to_table(group.table)
            || group.page_count == 0
            || group.page_count as usize > N
            || group.exact_owner_full_pid == 0
            || group.exact_owner_full_pid == OWNER_LOCKED
            || group.group_authority_epoch == 0
        {
            return false;
        }
        let mut hasher = Sha256::new();
        hasher.update(RES_CONTIGUOUS_GROUP_AUTHORITY_DIGEST_DOMAIN_V1);
        hasher.update(group.base.0.to_le_bytes());
        hasher.update(group.page_count.to_le_bytes());
        hasher.update(group.exact_owner_full_pid.to_le_bytes());
        hasher.update(group.group_authority_epoch.to_le_bytes());
        for offset in 0..group.page_count {
            let Some(resource) = group
                .table
                .contiguous_phys_page_resource(group.base, offset)
            else {
                return false;
            };
            let Ok(index) = reservation
                .resources
                .binary_search_by_key(&resource.0, |entry| {
                    ResTable::<N>::decode_slot(entry.original_slot).0.0
                })
            else {
                return false;
            };
            let entry = &reservation.resources[index];
            let (generation, key_id, expiry) = ResTable::<N>::decode_meta(entry.original_meta);
            let authority = ResAuthoritySnapshotV1 {
                meta: ResMeta {
                    owner: group.exact_owner_full_pid,
                    generation,
                    key_id,
                    expiry,
                },
                incarnation: entry.incarnation,
            };
            if !reservation.matches_dependency_action_exact(
                resource,
                authority,
                ResGroupExitTerminalAction::Release,
                1,
                0,
            ) || group.table.dependency_pins[entry.idx].load(Ordering::Acquire) != 1
            {
                return false;
            }
            let mut tuple = [0u8; 24];
            tuple[0..4].copy_from_slice(&resource.0.to_le_bytes());
            tuple[4..8].copy_from_slice(&group.exact_owner_full_pid.to_le_bytes());
            tuple[8..10].copy_from_slice(&generation.to_le_bytes());
            tuple[10] = key_id;
            tuple[12..16].copy_from_slice(&expiry.to_le_bytes());
            tuple[16..24].copy_from_slice(&entry.incarnation.to_le_bytes());
            hasher.update(tuple);
            visit(tuple);
        }
        abi::proof::Digest256::from_bytes(hasher.finalize().into()) == group.group_authority_digest
    }

    /// Full validation precedes the first dependency write. No frame or RES
    /// identity is returned here; the enclosing endpoint retains allocations.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retire_dependencies_in_group_infallible(
        &mut self,
        reservation: &ResGroupExitReservation<'_, N>,
    ) {
        if !self.for_each_reserved_authority_tuple_exact(reservation, |_| {}) {
            res_contiguous_group_dependency_pin_fail_stop();
        }
        self.terminal = true;
        self.group.active = false;
        for offset in (0..self.group.page_count).rev() {
            let resource = self
                .group
                .table
                .contiguous_phys_page_resource(self.group.base, offset)
                .unwrap_or_else(|| res_contiguous_group_dependency_pin_fail_stop());
            let index = reservation
                .resources
                .binary_search_by_key(&resource.0, |entry| {
                    ResTable::<N>::decode_slot(entry.original_slot).0.0
                })
                .unwrap_or_else(|_| res_contiguous_group_dependency_pin_fail_stop());
            if self.group.table.dependency_pins[reservation.resources[index].idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                res_contiguous_group_dependency_pin_fail_stop();
            }
        }
    }

    pub(crate) fn base(&self) -> ResId {
        self.group.base()
    }

    pub(crate) fn page_count(&self) -> u32 {
        self.group.page_count()
    }

    pub(crate) fn exact_owner_full_pid(&self) -> u32 {
        self.group.exact_owner_full_pid()
    }

    pub(crate) fn group_authority_epoch(&self) -> u64 {
        self.group.group_authority_epoch()
    }

    #[cfg(test)]
    pub(crate) fn group_authority_digest(&self) -> abi::proof::Digest256 {
        self.group.group_authority_digest()
    }

    pub(crate) fn resident_exact(&self) -> bool {
        !self.terminal && self.group.resident_exact()
    }

    pub(crate) fn for_each_authority_tuple_exact(&self, visit: impl FnMut([u8; 24])) -> bool {
        !self.terminal && self.group.for_each_authority_tuple_exact(visit)
    }

    fn retire_hidden_in_place(&mut self) {
        if self.terminal {
            return;
        }
        if self
            .group
            .table
            .retire_fresh_contiguous_group_dependency_authority(
                self.group.base,
                self.group.page_count,
                self.group.exact_owner_full_pid,
                self.group.group_authority_epoch,
                self.group.group_authority_digest,
            )
            .is_err()
        {
            res_contiguous_group_dependency_pin_fail_stop();
        }
        self.group.active = false;
        self.terminal = true;
    }
}

impl<const N: usize> Drop for ResContiguousFreshGroupCustodyV1<'_, N> {
    fn drop(&mut self) {
        self.retire_hidden_in_place();
    }
}

#[cold]
#[track_caller]
fn res_contiguous_group_dependency_pin_fail_stop() -> ! {
    #[cfg(test)]
    panic!("contiguous PHYS_PAGE dependency-group custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::ResContiguousGroupDependencyPin,
        &[],
    );
}

/// Linear custody for the RES side of capability publication.
///
/// A newly acquired owner remains counted as an active RES owner operation
/// until the matching CapSlot has either been published or the exact claim is
/// rolled back.  This prevents group-exit installation from observing an RES
/// owner for which capability publication is still undecided.
#[must_use = "RES claim custody must complete capability publication or roll back"]
pub struct ResClaimPublicationCustodyV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    res: ResId,
    idx: usize,
    publish_slot: u64,
    locked_slot: u64,
    raw_meta: u64,
    incarnation: u64,
    disposition: ClaimDispositionV1,
    _owner_operation: ResOwnerOperationGuard<'a, N>,
    terminal: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<'a, const N: usize> ResClaimPublicationCustodyV1<'a, N> {
    pub(crate) fn disposition(&self) -> ClaimDispositionV1 {
        self.disposition
    }

    /// Return the exact authority that this operation will publish, but only
    /// when it created a fresh RES incarnation and still owns the locked slot.
    ///
    /// An idempotent same-owner claim is deliberately not convertible into a
    /// fresh-creation authority. Callers that create a new externally visible
    /// object must fail closed on `None`; otherwise an older same-ResId
    /// incarnation could be rebound to the replacement object.
    #[allow(
        dead_code,
        reason = "shared RES source is also compiled as the host lifecycle-core library, where the aarch64 initial-image caller is absent"
    )]
    pub(crate) fn newly_acquired_authority_exact(
        &self,
        expected_res: ResId,
        expected_owner: u32,
    ) -> Option<ResAuthoritySnapshotV1> {
        if self.disposition != ClaimDispositionV1::NewlyAcquired
            || self.res != expected_res
            || expected_owner == 0
            || expected_owner == OWNER_LOCKED
            || !self.exact_lock_is_intact()
        {
            return None;
        }
        let (published_res, published_owner) = ResTable::<N>::decode_slot(self.publish_slot);
        let (generation, key_id, expiry) = ResTable::<N>::decode_meta(self.raw_meta);
        if published_res != expected_res
            || published_owner != expected_owner
            || generation == 0
            || self.incarnation == 0
        {
            return None;
        }
        Some(ResAuthoritySnapshotV1 {
            meta: ResMeta {
                owner: expected_owner,
                generation,
                key_id,
                expiry,
            },
            incarnation: self.incarnation,
        })
    }

    pub(crate) fn complete_capability_publication(mut self) {
        if self.restore_published_owner_in_place().is_err() {
            res_claim_publication_fail_stop();
        }
        self.terminal = true;
    }

    /// Publish the exact owner while atomically retaining a resource-local
    /// dependency.  The dependency count is installed while the slot is still
    /// `OWNER_LOCKED`; after owner publication every mutation path observes the
    /// pin and fails without changing state.
    #[allow(
        dead_code,
        reason = "shared RES source is also compiled without the kernel DMA lifetime owner"
    )]
    pub(crate) fn complete_publication_with_dependency_pin(mut self) -> ResDependencyPinV1<'a, N> {
        if !self.exact_lock_is_intact()
            || self.table.dependency_pins[self.idx]
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    count.checked_add(1)
                })
                .is_err()
        {
            res_claim_publication_fail_stop();
        }
        if self.restore_published_owner_in_place().is_err() {
            self.table.dependency_pins[self.idx].fetch_sub(1, Ordering::AcqRel);
            res_claim_publication_fail_stop();
        }
        let (_, owner) = ResTable::<N>::decode_slot(self.publish_slot);
        self.terminal = true;
        ResDependencyPinV1 {
            table: self.table,
            res: self.res,
            idx: self.idx,
            raw_meta: self.raw_meta,
            incarnation: self.incarnation,
            owner,
            active: true,
        }
    }

    pub fn rollback_capability_publication(mut self) {
        if self.abort_publication_in_place().is_err() {
            res_claim_publication_fail_stop();
        }
        self.terminal = true;
    }

    fn exact_lock_is_intact(&self) -> bool {
        self.table.slots[self.idx].load(Ordering::Acquire) == self.locked_slot
            && self.table.meta[self.idx].load(Ordering::Acquire) == self.raw_meta
            && self.incarnation != 0
            && self.table.incarnations[self.idx].load(Ordering::Acquire) == self.incarnation
    }

    fn restore_published_owner_in_place(&mut self) -> Result<(), ResTableError> {
        if !self.exact_lock_is_intact() {
            return Err(ResTableError::Race);
        }
        self.table.slots[self.idx]
            .compare_exchange(
                self.locked_slot,
                self.publish_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| ())
            .map_err(|_| ResTableError::Race)
    }

    fn abort_publication_in_place(&mut self) -> Result<(), ResTableError> {
        match self.disposition {
            ClaimDispositionV1::NewlyAcquired => self.rollback_newly_acquired_in_place(),
            ClaimDispositionV1::AlreadyOwnedByCaller => self.restore_published_owner_in_place(),
        }
    }

    fn rollback_newly_acquired_in_place(&mut self) -> Result<(), ResTableError> {
        if !self.exact_lock_is_intact() {
            return Err(ResTableError::Race);
        }

        let (generation, key_id, expiry) = ResTable::<N>::decode_meta(self.raw_meta);
        let bumped = ResTable::<N>::released_generation(generation)
            .ok_or(ResTableError::GenerationExhausted)?;
        self.table.meta[self.idx].store(
            ResTable::<N>::encode_meta(bumped, key_id, expiry),
            Ordering::Release,
        );
        self.table.slots[self.idx]
            .store(ResTable::<N>::encode_slot(self.res, 0), Ordering::Release);
        Ok(())
    }
}

impl<const N: usize> Drop for ResClaimPublicationCustodyV1<'_, N> {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        if self.abort_publication_in_place().is_err() {
            res_claim_publication_fail_stop();
        }
        self.terminal = true;
    }
}

#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86_64 Phase 5 production adapter owns hidden RES publication; the AArch64 Phase 6 lifecycle origin is not connected"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResHiddenPublishedClaimPhaseV1 {
    HiddenResident,
    VisibleRetained,
}

/// Move-only custody for one freshly acquired RES claim whose owner word is
/// installed before a higher-level selector CAS.
///
/// A retained dependency pin makes every ordinary mutation fail while the
/// claim is hidden.  Selector-CAS loss can therefore reverse the exact live
/// incarnation to its tombstone without a race.  Entering visible ownership
/// changes only this Rust-owned phase; terminal teardown must explicitly
/// remove the dependency pin before the ordinary group-exit release.
#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86_64 Phase 5 production adapter owns hidden RES custody; the AArch64 Phase 6 lifecycle origin is not connected"
    )
)]
#[must_use = "hidden-published RES custody must roll back, enter visible custody, or retire"]
pub(crate) struct ResHiddenPublishedClaimCustodyV1<'a, const N: usize> {
    dependency: Option<ResDependencyPinV1<'a, N>>,
    res: ResId,
    owner: u32,
    authority: ResAuthoritySnapshotV1,
    phase: ResHiddenPublishedClaimPhaseV1,
    armed: bool,
    _not_sync: PhantomData<core::cell::Cell<()>>,
}

#[cfg_attr(
    all(not(test), target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "the x86_64 Phase 5 production adapter consumes hidden RES transitions; the AArch64 Phase 6 lifecycle origin is not connected"
    )
)]
impl<'a, const N: usize> ResHiddenPublishedClaimCustodyV1<'a, N> {
    pub(crate) const fn resource(&self) -> ResId {
        self.res
    }

    pub(crate) const fn owner(&self) -> u32 {
        self.owner
    }

    pub(crate) const fn authority(&self) -> ResAuthoritySnapshotV1 {
        self.authority
    }

    /// Observation only: an exact read pin may temporarily hide the owner
    /// word. This does not grant a writer the right to acquire that lock.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn retained_custody_is_exact(&self) -> bool {
        let Some(dependency) = self.dependency.as_ref() else {
            return false;
        };
        let slot = dependency.table.slots[dependency.idx].load(Ordering::Acquire);
        let (res, owner) = ResTable::<N>::decode_slot(slot);
        self.armed
            && dependency.matches_authority_exact(self.res, self.authority)
            && dependency.owner == self.owner
            && self.authority.meta.owner == self.owner
            && res == self.res
            && (owner == self.owner || owner == OWNER_LOCKED)
            && dependency.table.dependency_pins[dependency.idx].load(Ordering::Acquire) >= 1
    }

    /// The sole retained dependency itself supplies mutation custody. There
    /// is never an unpin -> ordinary reservation window.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn begin_visible_rotation_exact<'claim>(
        &'claim mut self,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResPinnedRotationGuardV1<'claim, 'a, N>, ResTableError> {
        if self.phase != ResHiddenPublishedClaimPhaseV1::VisibleRetained
            || !self.retained_custody_is_exact()
            || expected != self.authority
        {
            return Err(ResTableError::Race);
        }
        let dependency = self.dependency.as_ref().ok_or(ResTableError::Race)?;
        let table = dependency.table;
        let idx = dependency.idx;
        let raw_meta = dependency.raw_meta;
        let incarnation = dependency.incarnation;
        let owner_operation = table
            .begin_owner_operation(&[self.owner])
            .map_err(|()| ResTableError::Locked)?;
        if table.dependency_pins[idx].load(Ordering::Acquire) != 1 {
            return Err(ResTableError::DependencyPinned);
        }
        let original_slot = ResTable::<N>::encode_slot(self.res, self.owner);
        let locked_slot = ResTable::<N>::encode_slot(self.res, OWNER_LOCKED);
        table.slots[idx]
            .compare_exchange(
                original_slot,
                locked_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ResTableError::Locked)?;
        let guard = ResPinnedRotationGuardV1 {
            claim: self,
            table,
            idx,
            original_slot,
            locked_slot,
            raw_meta,
            incarnation,
            owner_operation: Some(owner_operation),
            committed: false,
        };
        if table.meta[idx].load(Ordering::Acquire) != raw_meta
            || table.incarnations[idx].load(Ordering::Acquire) != incarnation
            || table.dependency_pins[idx].load(Ordering::Acquire) != 1
        {
            return Err(ResTableError::Race);
        }
        Ok(guard)
    }

    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        let Some(dependency) = self.dependency.as_ref() else {
            return false;
        };
        self.armed
            && dependency.active
            && dependency.res == self.res
            && dependency.owner == self.owner
            && dependency.raw_meta
                == ResTable::<N>::encode_meta(
                    self.authority.meta.generation,
                    self.authority.meta.key_id,
                    self.authority.meta.expiry,
                )
            && dependency.incarnation == self.authority.incarnation
            && dependency.table.authority_snapshot_of(self.res) == Some(self.authority)
            && dependency.table.dependency_pins[dependency.idx].load(Ordering::Acquire) == 1
    }

    /// Post-selector-CAS transition. No RES slot, metadata, incarnation, or
    /// dependency counter is changed.
    pub(crate) fn enter_visible_retained_ownership_infallible(
        &mut self,
        admission: crate::proc::unpublished_generation::ExecutionGenerationAdmissionBindingV1,
    ) {
        if self.phase != ResHiddenPublishedClaimPhaseV1::HiddenResident
            || !self.revalidate_hidden_or_visible_exact()
            || admission.identity().full_pid() != self.owner
        {
            res_claim_publication_fail_stop();
        }
        self.phase = ResHiddenPublishedClaimPhaseV1::VisibleRetained;
    }

    /// Reverse a known pre-CAS hidden publication. The dependency pin owns the
    /// exact live incarnation, so this is one live->locked->tombstone
    /// transition and cannot release a replacement claim.
    pub(crate) fn rollback_hidden_publication_infallible(mut self) {
        if self.phase != ResHiddenPublishedClaimPhaseV1::HiddenResident
            || !self.revalidate_hidden_or_visible_exact()
        {
            core::mem::forget(self);
            res_claim_publication_fail_stop();
        }
        let mut dependency = self
            .dependency
            .take()
            .unwrap_or_else(|| res_claim_publication_fail_stop());
        if dependency
            .release_owned_resource_exact(self.res, self.owner)
            .is_err()
        {
            core::mem::forget(dependency);
            core::mem::forget(self);
            res_claim_publication_fail_stop();
        }
        core::mem::forget(dependency);
        self.armed = false;
    }
}

impl<const N: usize> Drop for ResHiddenPublishedClaimCustodyV1<'_, N> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.phase == ResHiddenPublishedClaimPhaseV1::VisibleRetained {
            self.armed = false;
            res_claim_publication_fail_stop();
        }
        let Some(mut dependency) = self.dependency.take() else {
            self.armed = false;
            res_claim_publication_fail_stop();
        };
        if dependency
            .release_owned_resource_exact(self.res, self.owner)
            .is_err()
        {
            core::mem::forget(dependency);
            self.armed = false;
            res_claim_publication_fail_stop();
        }
        core::mem::forget(dependency);
        self.armed = false;
    }
}

/// Before commit, Drop restores only the slot lock. After commit the updated
/// claim and the publication owner must both reach their actual consumer.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ResPinnedRotationGuardV1<'claim, 'a, const N: usize> {
    claim: &'claim mut ResHiddenPublishedClaimCustodyV1<'a, N>,
    table: &'a ResTable<N>,
    idx: usize,
    original_slot: u64,
    locked_slot: u64,
    raw_meta: u64,
    incarnation: u64,
    owner_operation: Option<ResOwnerOperationGuard<'a, N>>,
    committed: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) enum ResPinnedRotationOutcomeV1<'a, const N: usize> {
    Rotated(
        ResAuthoritySnapshotV1,
        ResPinnedRotationPublicationV1<'a, N>,
    ),
    RetiredExhausted(
        ResAuthoritySnapshotV1,
        ResPinnedRotationPublicationV1<'a, N>,
    ),
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<'a, const N: usize> ResPinnedRotationGuardV1<'_, 'a, N> {
    pub(crate) fn commit(mut self) -> ResPinnedRotationOutcomeV1<'a, N> {
        if self.table.slots[self.idx].load(Ordering::Acquire) != self.locked_slot
            || self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
            || self.table.dependency_pins[self.idx].load(Ordering::Acquire) != 1
        {
            res_claim_publication_fail_stop();
        }
        let old = self.claim.authority;
        let generation = ResTable::<N>::next_live_generation(old.meta.generation);
        let meta = ResMeta {
            owner: if generation.is_some() {
                old.meta.owner
            } else {
                0
            },
            generation: generation.unwrap_or(0),
            key_id: old.meta.key_id,
            expiry: old.meta.expiry,
        };
        let raw_meta = ResTable::<N>::encode_meta(meta.generation, meta.key_id, meta.expiry);
        let authority = ResAuthoritySnapshotV1 {
            meta,
            incarnation: old.incarnation,
        };
        self.claim.authority = authority;
        if generation.is_some() {
            self.claim
                .dependency
                .as_mut()
                .unwrap_or_else(|| res_claim_publication_fail_stop())
                .raw_meta = raw_meta;
        } else {
            if self.table.dependency_pins[self.idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                res_claim_publication_fail_stop();
            }
            let mut dependency = self
                .claim
                .dependency
                .take()
                .unwrap_or_else(|| res_claim_publication_fail_stop());
            dependency.active = false;
            drop(dependency);
            self.claim.armed = false;
        }
        self.table.meta[self.idx].store(raw_meta, Ordering::Release);
        let publication = ResPinnedRotationPublicationV1 {
            table: self.table,
            idx: self.idx,
            locked_slot: self.locked_slot,
            published_slot: ResTable::<N>::encode_slot(self.claim.res, meta.owner),
            raw_meta,
            incarnation: self.incarnation,
            pins: u32::from(generation.is_some()),
            _owner_operation: self.owner_operation.take(),
            armed: true,
        };
        self.committed = true;
        if generation.is_some() {
            ResPinnedRotationOutcomeV1::Rotated(authority, publication)
        } else {
            ResPinnedRotationOutcomeV1::RetiredExhausted(authority, publication)
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> Drop for ResPinnedRotationGuardV1<'_, '_, N> {
    fn drop(&mut self) {
        if !self.committed
            && self.table.slots[self.idx]
                .compare_exchange(
                    self.locked_slot,
                    self.original_slot,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            res_claim_publication_fail_stop();
        }
    }
}

/// Post-mutation custody: the exact RES lock and owner-operation fence remain
/// held until the updated member owner has been restored. Drop cannot undo
/// issued bytes or revive an invalidated generation.
#[must_use = "restore the updated consumer owner before publishing the RES slot"]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ResPinnedRotationPublicationV1<'a, const N: usize> {
    table: &'a ResTable<N>,
    idx: usize,
    locked_slot: u64,
    published_slot: u64,
    raw_meta: u64,
    incarnation: u64,
    pins: u32,
    _owner_operation: Option<ResOwnerOperationGuard<'a, N>>,
    armed: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> ResPinnedRotationPublicationV1<'_, N> {
    pub(crate) fn finish_infallible(mut self) {
        if !self.armed
            || self.table.meta[self.idx].load(Ordering::Acquire) != self.raw_meta
            || self.table.incarnations[self.idx].load(Ordering::Acquire) != self.incarnation
            || self.table.dependency_pins[self.idx].load(Ordering::Acquire) != self.pins
            || self.table.slots[self.idx]
                .compare_exchange(
                    self.locked_slot,
                    self.published_slot,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            res_claim_publication_fail_stop();
        }
        self.armed = false;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const N: usize> Drop for ResPinnedRotationPublicationV1<'_, N> {
    fn drop(&mut self) {
        if self.armed {
            res_claim_publication_fail_stop();
        }
    }
}

impl<'a, const N: usize> ResClaimPublicationCustodyV1<'a, N> {
    /// Install one fresh exact owner pre-CAS and retain a dependency pin that
    /// makes every mutation path fail until explicit rollback or retirement.
    /// Same-owner/idempotent claims are never convertible.
    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "the x86_64 Phase 5 production adapter completes hidden RES publication; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) fn complete_hidden_publication_exact(
        self,
        expected_res: ResId,
        expected_owner: u32,
        expected_authority: ResAuthoritySnapshotV1,
    ) -> Result<ResHiddenPublishedClaimCustodyV1<'a, N>, Self> {
        if self.disposition != ClaimDispositionV1::NewlyAcquired
            || self.newly_acquired_authority_exact(expected_res, expected_owner)
                != Some(expected_authority)
        {
            return Err(self);
        }
        let dependency = self.complete_publication_with_dependency_pin();
        let exact = dependency.res == expected_res
            && dependency.owner == expected_owner
            && dependency.raw_meta
                == ResTable::<N>::encode_meta(
                    expected_authority.meta.generation,
                    expected_authority.meta.key_id,
                    expected_authority.meta.expiry,
                )
            && dependency.incarnation == expected_authority.incarnation;
        if !exact {
            core::mem::forget(dependency);
            res_claim_publication_fail_stop();
        }
        Ok(ResHiddenPublishedClaimCustodyV1 {
            dependency: Some(dependency),
            res: expected_res,
            owner: expected_owner,
            authority: expected_authority,
            phase: ResHiddenPublishedClaimPhaseV1::HiddenResident,
            armed: true,
            _not_sync: PhantomData,
        })
    }
}

#[cold]
#[track_caller]
fn res_claim_publication_fail_stop() -> ! {
    #[cfg(test)]
    panic!("RES claim publication custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::CapStopReason::ResClaimPublication,
        &[],
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResTableError {
    NotFound,
    Locked,
    DependencyPinned,
    OwnerMismatch,
    Race,
    GenerationExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResMeta {
    pub owner: u32,
    pub generation: u16,
    pub key_id: u8,
    pub expiry: u32,
}

/// Exact capability-authentication incarnation for one live RES slot.
///
/// `generation` remains a bounded per-incarnation lifecycle counter, while
/// this noncycling value prevents an old token from becoming valid again when
/// a reclaimed ResId is placed in another hash-table slot with generation 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResAuthoritySnapshotV1 {
    pub(crate) meta: ResMeta,
    pub(crate) incarnation: u64,
}

impl<const N: usize> ResTable<N> {
    /// Disperse consecutive frame numbers before linear probing. Multiplication
    /// by an odd constant permutes the buckets of a power-of-two table.
    #[inline]
    fn probe_start(res: ResId) -> usize {
        res.0.wrapping_mul(0x9e37_79b1) as usize % N
    }

    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; N],
            meta: [const { AtomicU64::new(0) }; N],
            incarnations: [const { AtomicU64::new(0) }; N],
            origins: [const { AtomicU8::new(ResIdentityOriginV1::Dynamic as u8) }; N],
            dependency_pins: [const { AtomicU32::new(0) }; N],
            next_incarnation: AtomicU64::new(1),
            next_contiguous_group_epoch: AtomicU64::new(1),
            active_owner_operations: AtomicU64::new(0),
            group_exit_state: AtomicU64::new(GROUP_EXIT_IDLE),
            group_exit_epoch: AtomicU64::new(0),
            group_exit_owner_count: AtomicU64::new(0),
            group_exit_owners: [const { AtomicU32::new(0) }; N],
            group_exit_retained_count: AtomicU64::new(0),
            owner_fence_refusals: AtomicU64::new(0),
        }
    }

    /// See `owner_fence_refusals`. Sample before an owner operation and
    /// compare after it was refused: a change means a group exit may have
    /// refused it, and asking again after the exit is the answer.
    #[allow(
        dead_code,
        reason = "only the AArch64 PCI IRQ control adapter reads it; x86_64 and the host lifecycle-core library compile RES without it"
    )]
    pub(crate) fn owner_fence_refusals(&self) -> u64 {
        self.owner_fence_refusals.load(Ordering::Acquire)
    }

    fn owner_is_fenced(&self, pid: u32) -> bool {
        let count = self.group_exit_owner_count.load(Ordering::Acquire) as usize;
        self.group_exit_owners[..count.min(N)]
            .iter()
            .any(|owner| owner.load(Ordering::Acquire) == pid)
    }

    fn begin_owner_operation(&self, owners: &[u32]) -> Result<ResOwnerOperationGuard<'_, N>, ()> {
        loop {
            let before = self.group_exit_state.load(Ordering::Acquire);
            if before == GROUP_EXIT_INSTALLING
                || (before == GROUP_EXIT_ACTIVE
                    && owners.iter().copied().any(|pid| self.owner_is_fenced(pid)))
            {
                self.owner_fence_refusals.fetch_add(1, Ordering::AcqRel);
                return Err(());
            }
            self.active_owner_operations.fetch_add(1, Ordering::AcqRel);
            let after = self.group_exit_state.load(Ordering::Acquire);
            if after == before
                && !(after == GROUP_EXIT_ACTIVE
                    && owners.iter().copied().any(|pid| self.owner_is_fenced(pid)))
            {
                return Ok(ResOwnerOperationGuard { table: self });
            }
            self.active_owner_operations.fetch_sub(1, Ordering::AcqRel);
            if after != GROUP_EXIT_IDLE {
                self.owner_fence_refusals.fetch_add(1, Ordering::AcqRel);
                return Err(());
            }
        }
    }

    fn owner_set_is_canonical(owners: &[u32]) -> bool {
        !owners.is_empty()
            && owners.len() <= N
            && owners
                .iter()
                .copied()
                .all(|pid| pid != 0 && pid != OWNER_LOCKED)
            && owners.windows(2).all(|pair| pair[0] < pair[1])
    }

    fn witness_set_is_canonical(
        witnesses: &[ResGroupExitResourceWitness],
        nonrelease_only: bool,
    ) -> bool {
        witnesses.iter().all(|witness| {
            witness.generation != 0
                && witness.owner != OWNER_LOCKED
                && (!nonrelease_only || witness.action == ResGroupExitTerminalAction::RetainLocked)
        }) && witnesses
            .windows(2)
            .all(|pair| pair[0].res.0 < pair[1].res.0)
    }

    fn active_owner_set_matches(&self, owners: &[u32]) -> bool {
        self.group_exit_owner_count.load(Ordering::Acquire) as usize == owners.len()
            && owners
                .iter()
                .copied()
                .enumerate()
                .all(|(idx, pid)| self.group_exit_owners[idx].load(Ordering::Acquire) == pid)
    }

    fn clear_group_exit_fence(&self) {
        self.group_exit_state
            .store(GROUP_EXIT_INSTALLING, Ordering::Release);
        let count = self.group_exit_owner_count.swap(0, Ordering::AcqRel) as usize;
        for owner in &self.group_exit_owners[..count.min(N)] {
            owner.store(0, Ordering::Release);
        }
        self.group_exit_retained_count.store(0, Ordering::Release);
        self.group_exit_state
            .store(GROUP_EXIT_IDLE, Ordering::Release);
    }

    pub fn begin_group_exit_reservation(
        &self,
        canonical_owners: &[u32],
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_inner(canonical_owners, None)
    }

    pub fn begin_group_exit_reservation_with_retained(
        &self,
        canonical_owners: &[u32],
        canonical_retained: &[ResGroupExitResourceWitness],
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        if canonical_retained
            .iter()
            .any(|witness| witness.action != ResGroupExitTerminalAction::RetainLocked)
        {
            return Err(ResGroupExitReservationError::InvalidWitnessSet);
        }
        self.begin_group_exit_reservation_with_retained_inner(
            canonical_owners,
            canonical_retained,
            None,
        )
    }

    pub fn begin_group_exit_reservation_with_actions(
        &self,
        canonical_owners: &[u32],
        canonical_actions: &[ResGroupExitResourceWitness],
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_with_policy_inner(
            ResGroupExitReservationPolicy::LegacyAllOwnersRetire { canonical_owners },
            canonical_actions,
            &[],
            None,
        )
    }

    /// Reserve every resource owned by the canonical address-space root set.
    /// Retiring owners default to release while surviving root owners remain
    /// locked until the infallible terminal restores their exact ownership.
    pub fn begin_group_exit_reservation_for_root_members(
        &self,
        canonical_root_members: &[u32],
        canonical_retiring_members: &[u32],
        canonical_actions: &[ResGroupExitResourceWitness],
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_for_root_members_inner(
            canonical_root_members,
            canonical_retiring_members,
            canonical_actions,
            &[],
            None,
        )
    }

    /// Reserve a canonical root set while preserving an exact, caller-owned
    /// mapping-dependency inventory across the descriptor/TLBI terminal.
    /// Generic callers remain on the zero-dependency entrypoint above.
    #[allow(
        dead_code,
        reason = "the host lifecycle-core target omits the aarch64 page-table retirement adapter"
    )]
    pub(crate) fn begin_group_exit_reservation_for_root_members_with_dependencies(
        &self,
        canonical_root_members: &[u32],
        canonical_retiring_members: &[u32],
        canonical_actions: &[ResGroupExitResourceWitness],
        canonical_dependencies: &[ResGroupExitDependencyWitnessV1],
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_for_root_members_inner(
            canonical_root_members,
            canonical_retiring_members,
            canonical_actions,
            canonical_dependencies,
            None,
        )
    }

    fn begin_group_exit_reservation_inner(
        &self,
        canonical_owners: &[u32],
        fail_after_locks: Option<usize>,
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_with_retained_inner(
            canonical_owners,
            &[],
            fail_after_locks,
        )
    }

    fn begin_group_exit_reservation_with_retained_inner(
        &self,
        canonical_owners: &[u32],
        canonical_retained: &[ResGroupExitResourceWitness],
        fail_after_locks: Option<usize>,
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_with_policy_inner(
            ResGroupExitReservationPolicy::LegacyAllOwnersRetire { canonical_owners },
            canonical_retained,
            &[],
            fail_after_locks,
        )
    }

    fn begin_group_exit_reservation_for_root_members_inner(
        &self,
        canonical_root_members: &[u32],
        canonical_retiring_members: &[u32],
        canonical_actions: &[ResGroupExitResourceWitness],
        canonical_dependencies: &[ResGroupExitDependencyWitnessV1],
        fail_after_locks: Option<usize>,
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        self.begin_group_exit_reservation_with_policy_inner(
            ResGroupExitReservationPolicy::RootMembers {
                canonical_root_members,
                canonical_retiring_members,
            },
            canonical_actions,
            canonical_dependencies,
            fail_after_locks,
        )
    }

    fn begin_group_exit_reservation_with_policy_inner(
        &self,
        policy: ResGroupExitReservationPolicy<'_>,
        canonical_actions: &[ResGroupExitResourceWitness],
        canonical_dependencies: &[ResGroupExitDependencyWitnessV1],
        fail_after_locks: Option<usize>,
    ) -> Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError> {
        let canonical_owners = policy.fence_owners();
        if !Self::owner_set_is_canonical(canonical_owners) {
            return Err(ResGroupExitReservationError::InvalidOwnerSet);
        }
        if let ResGroupExitReservationPolicy::RootMembers {
            canonical_root_members,
            canonical_retiring_members,
        } = policy
        {
            if !Self::owner_set_is_canonical(canonical_retiring_members)
                || !canonical_retiring_members
                    .iter()
                    .all(|pid| canonical_root_members.binary_search(pid).is_ok())
            {
                return Err(ResGroupExitReservationError::InvalidOwnerSet);
            }
        }
        if canonical_actions.len() > N || !Self::witness_set_is_canonical(canonical_actions, true) {
            return Err(ResGroupExitReservationError::InvalidWitnessSet);
        }
        if canonical_dependencies.len() > N
            || canonical_dependencies.iter().any(|witness| {
                witness.res.0 == 0
                    || witness.authority.meta.owner == 0
                    || witness.authority.meta.owner == OWNER_LOCKED
                    || witness.authority.meta.generation == 0
                    || witness.authority.incarnation == 0
                    || witness.armed_count == 0
                    || witness.terminal_count > witness.armed_count
            })
            || canonical_dependencies
                .windows(2)
                .any(|pair| pair[0].res.0 >= pair[1].res.0)
        {
            return Err(ResGroupExitReservationError::InvalidWitnessSet);
        }
        if let ResGroupExitReservationPolicy::RootMembers {
            canonical_retiring_members,
            ..
        } = policy
        {
            if canonical_actions.iter().any(|witness| {
                witness.action == ResGroupExitTerminalAction::RetainLocked
                    && canonical_retiring_members
                        .binary_search(&witness.owner)
                        .is_ok()
            }) {
                return Err(ResGroupExitReservationError::InvalidWitnessSet);
            }
        }

        let observed_state = self.group_exit_state.load(Ordering::Acquire);
        if observed_state == GROUP_EXIT_ACTIVE {
            let observed_epoch = self.group_exit_epoch.load(Ordering::Acquire);
            let owner_set_matches = self.active_owner_set_matches(canonical_owners);
            let retained_count = self.group_exit_retained_count.load(Ordering::Acquire) as usize;
            let verified_epoch = self.group_exit_epoch.load(Ordering::Acquire);
            let verified_state = self.group_exit_state.load(Ordering::Acquire);
            if verified_state != GROUP_EXIT_ACTIVE || verified_epoch != observed_epoch {
                return Err(ResGroupExitReservationError::Race);
            }
            // The live slots deliberately hide their original owners while
            // locked, and the journal belongs exclusively to the owner guard.
            // Empty-retained reservations are therefore exactly replayable;
            // retained-active identity is fail-closed rather than guessed.
            return if policy.active_replay_is_allowed()
                && owner_set_matches
                && retained_count == 0
                && canonical_actions.is_empty()
            {
                Ok(ResGroupExitReservationBegin::Replay(
                    ResGroupExitReservationReplay {
                        epoch: observed_epoch,
                        owner_count: canonical_owners.len(),
                    },
                ))
            } else {
                Err(ResGroupExitReservationError::Busy)
            };
        }
        if observed_state != GROUP_EXIT_IDLE {
            return Err(ResGroupExitReservationError::Busy);
        }
        // Look before closing. While somebody holds a row this exit has to
        // wait anyway, and closing first refused that holder's next step for
        // nothing: a program being loaded pins one page after another. The
        // same question is asked again below, once nobody new can come in.
        if self.active_owner_operations.load(Ordering::Acquire) != 0 {
            return Err(ResGroupExitReservationError::Race);
        }
        if self
            .group_exit_state
            .compare_exchange(
                GROUP_EXIT_IDLE,
                GROUP_EXIT_INSTALLING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(ResGroupExitReservationError::Busy);
        }

        if self.active_owner_operations.load(Ordering::Acquire) != 0 {
            self.group_exit_state
                .store(GROUP_EXIT_IDLE, Ordering::Release);
            return Err(ResGroupExitReservationError::Race);
        }

        for (idx, pid) in canonical_owners.iter().copied().enumerate() {
            self.group_exit_owners[idx].store(pid, Ordering::Release);
        }
        self.group_exit_owner_count
            .store(canonical_owners.len() as u64, Ordering::Release);
        // Root-member reservations are never replayable: their retiring set
        // is not observable once slots are locked. Keep the existing retained
        // discriminator nonzero so legacy callers cannot misclassify one as an
        // empty-action replay either.
        let replay_discriminator =
            canonical_actions
                .len()
                .saturating_add(if policy.active_replay_is_allowed() {
                    0
                } else {
                    1
                });
        self.group_exit_retained_count
            .store(replay_discriminator as u64, Ordering::Release);

        let Some(epoch) = self.group_exit_epoch.load(Ordering::Acquire).checked_add(1) else {
            self.clear_group_exit_fence();
            return Err(ResGroupExitReservationError::EpochExhausted);
        };
        self.group_exit_epoch.store(epoch, Ordering::Release);

        // The installing fence keeps all owner writes closed through journal
        // preparation. Record the few matching slot indices while sizing the
        // journal so common sparse exits only scan the global table once.
        let mut matching_indices = [0; 16];
        let mut reserved_resource_count = 0;
        for (idx, entry) in self.slots.iter().enumerate() {
            let slot = entry.load(Ordering::Acquire);
            if slot == 0
                || policy
                    .default_action_for_owner(Self::decode_slot(slot).1)
                    .is_none()
            {
                continue;
            }
            if let Some(index) = matching_indices.get_mut(reserved_resource_count) {
                *index = idx;
            }
            reserved_resource_count += 1;
        }
        let retained_resource_count = canonical_actions
            .iter()
            .filter(|witness| {
                witness.action == ResGroupExitTerminalAction::RetainLocked
                    && !policy.default_retain_witness_is_idempotent(witness.owner)
            })
            .count();
        let Some(journal_capacity) = reserved_resource_count.checked_add(retained_resource_count)
        else {
            self.clear_group_exit_fence();
            return Err(ResGroupExitReservationError::Capacity);
        };
        if journal_capacity > N {
            self.clear_group_exit_fence();
            return Err(ResGroupExitReservationError::Capacity);
        }
        let mut reservation = ResGroupExitReservation {
            table: self,
            epoch,
            resources: Vec::new(),
            terminal: false,
        };
        if reservation
            .resources
            .try_reserve_exact(journal_capacity)
            .is_err()
        {
            return Err(ResGroupExitReservationError::Capacity);
        }

        let (recorded_indices, full_scan_end) = if reserved_resource_count <= matching_indices.len()
        {
            (&matching_indices[..reserved_resource_count], 0)
        } else {
            (&[][..], N)
        };
        for idx in recorded_indices.iter().copied().chain(0..full_scan_end) {
            let original_slot = self.slots[idx].load(Ordering::Acquire);
            if original_slot == 0 {
                continue;
            }
            let (res, owner) = Self::decode_slot(original_slot);
            let Some(default_action) = policy.default_action_for_owner(owner) else {
                continue;
            };
            let dependency = canonical_dependencies
                .binary_search_by_key(&res.0, |witness| witness.res.0)
                .ok()
                .map(|dependency_index| canonical_dependencies[dependency_index]);
            let dependency_count_before = dependency.map_or(0, |witness| witness.armed_count);
            let dependency_count_after = dependency.map_or(0, |witness| witness.terminal_count);
            if dependency.is_some_and(|witness| {
                witness.authority.meta.owner != owner
                    || self.meta[idx].load(Ordering::Acquire)
                        != Self::encode_meta(
                            witness.authority.meta.generation,
                            witness.authority.meta.key_id,
                            witness.authority.meta.expiry,
                        )
                    || self.incarnations[idx].load(Ordering::Acquire)
                        != witness.authority.incarnation
            }) || self.dependency_pins[idx].load(Ordering::Acquire) != dependency_count_before
            {
                return Err(ResGroupExitReservationError::DependencyPinned);
            }
            let locked = Self::encode_slot(res, OWNER_LOCKED);
            let expected_slot = if fail_after_locks == Some(reservation.resources.len()) {
                original_slot ^ 1
            } else {
                original_slot
            };
            if self.slots[idx]
                .compare_exchange(expected_slot, locked, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err(ResGroupExitReservationError::Race);
            }
            if self.dependency_pins[idx].load(Ordering::Acquire) != dependency_count_before {
                self.slots[idx].store(original_slot, Ordering::Release);
                return Err(ResGroupExitReservationError::DependencyPinned);
            }
            let original_meta = self.meta[idx].load(Ordering::Acquire);
            let (generation, key_id, expiry) = Self::decode_meta(original_meta);
            if generation == 0 || generation == u16::MAX {
                self.slots[idx].store(original_slot, Ordering::Release);
                return Err(if generation == u16::MAX {
                    ResGroupExitReservationError::GenerationExhausted
                } else {
                    ResGroupExitReservationError::Race
                });
            }
            let Some(released_generation) = Self::released_generation(generation) else {
                self.slots[idx].store(original_slot, Ordering::Release);
                return Err(ResGroupExitReservationError::GenerationExhausted);
            };
            reservation.resources.push(ReservedResourceV1 {
                idx,
                original_slot,
                original_meta,
                incarnation: self.incarnations[idx].load(Ordering::Acquire),
                released_meta: Self::encode_meta(released_generation, key_id, expiry),
                action: default_action,
                dependency_count_before,
                dependency_count_after,
            });
        }

        if reservation.resources.len() != reserved_resource_count {
            return Err(ResGroupExitReservationError::Race);
        }
        for witness in canonical_actions {
            if witness.action != ResGroupExitTerminalAction::RetainLocked {
                return Err(ResGroupExitReservationError::InvalidWitnessSet);
            }
            if policy.default_retain_witness_is_idempotent(witness.owner) {
                let Some(reserved) = reservation.resources.iter().find(|reserved| {
                    ResTable::<N>::decode_slot(reserved.original_slot).0 == witness.res
                }) else {
                    return Err(ResGroupExitReservationError::Race);
                };
                let (_, original_owner) = Self::decode_slot(reserved.original_slot);
                let (generation, _, _) = Self::decode_meta(reserved.original_meta);
                if reserved.action != ResGroupExitTerminalAction::RetainLocked {
                    return Err(ResGroupExitReservationError::InvalidWitnessSet);
                }
                if original_owner != witness.owner || generation != witness.generation {
                    return Err(ResGroupExitReservationError::Race);
                }
                continue;
            }
            let mut idx = Self::probe_start(witness.res);
            let mut locked = false;
            for _ in 0..N {
                let original_slot = self.slots[idx].load(Ordering::Acquire);
                if original_slot == 0 {
                    break;
                }
                let (res, owner) = Self::decode_slot(original_slot);
                if res != witness.res {
                    idx = (idx + 1) % N;
                    continue;
                }
                if owner != witness.owner || canonical_owners.binary_search(&owner).is_ok() {
                    return Err(ResGroupExitReservationError::Race);
                }
                let dependency = canonical_dependencies
                    .binary_search_by_key(&res.0, |witness| witness.res.0)
                    .ok()
                    .map(|dependency_index| canonical_dependencies[dependency_index]);
                let dependency_count_before = dependency.map_or(0, |witness| witness.armed_count);
                let dependency_count_after = dependency.map_or(0, |witness| witness.terminal_count);
                if dependency.is_some_and(|witness| {
                    witness.authority.meta.owner != owner
                        || self.meta[idx].load(Ordering::Acquire)
                            != Self::encode_meta(
                                witness.authority.meta.generation,
                                witness.authority.meta.key_id,
                                witness.authority.meta.expiry,
                            )
                        || self.incarnations[idx].load(Ordering::Acquire)
                            != witness.authority.incarnation
                }) || self.dependency_pins[idx].load(Ordering::Acquire)
                    != dependency_count_before
                {
                    return Err(ResGroupExitReservationError::DependencyPinned);
                }
                let original_meta = self.meta[idx].load(Ordering::Acquire);
                if Self::decode_meta(original_meta).0 != witness.generation {
                    return Err(ResGroupExitReservationError::Race);
                }
                let expected_slot = if fail_after_locks == Some(reservation.resources.len()) {
                    original_slot ^ 1
                } else {
                    original_slot
                };
                if self.slots[idx]
                    .compare_exchange(
                        expected_slot,
                        Self::encode_slot(res, OWNER_LOCKED),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    return Err(ResGroupExitReservationError::Race);
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != dependency_count_before {
                    self.slots[idx].store(original_slot, Ordering::Release);
                    return Err(ResGroupExitReservationError::DependencyPinned);
                }
                if self.meta[idx].load(Ordering::Acquire) != original_meta {
                    self.slots[idx].store(original_slot, Ordering::Release);
                    return Err(ResGroupExitReservationError::Race);
                }
                reservation.resources.push(ReservedResourceV1 {
                    idx,
                    original_slot,
                    original_meta,
                    incarnation: self.incarnations[idx].load(Ordering::Acquire),
                    // This retained external owner never takes the release
                    // branch. Keeping its exact meta avoids a post-frontier
                    // generation calculation or sentinel interpretation.
                    released_meta: original_meta,
                    action: ResGroupExitTerminalAction::RetainLocked,
                    dependency_count_before,
                    dependency_count_after,
                });
                locked = true;
                break;
            }
            if !locked {
                return Err(ResGroupExitReservationError::Race);
            }
        }

        reservation
            .resources
            .sort_unstable_by_key(|reserved| Self::decode_slot(reserved.original_slot).0.0);
        if reservation.resources.windows(2).any(|pair| {
            Self::decode_slot(pair[0].original_slot).0 == Self::decode_slot(pair[1].original_slot).0
        }) {
            return Err(ResGroupExitReservationError::Race);
        }
        if canonical_dependencies.iter().any(|dependency| {
            reservation
                .resources
                .binary_search_by_key(&dependency.res.0, |reserved| {
                    Self::decode_slot(reserved.original_slot).0.0
                })
                .is_err()
        }) {
            return Err(ResGroupExitReservationError::InvalidWitnessSet);
        }
        if reservation.resources.iter().any(|reserved| {
            reserved.action == ResGroupExitTerminalAction::Release
                && reserved.dependency_count_after != 0
        }) {
            return Err(ResGroupExitReservationError::DependencyPinned);
        }

        self.group_exit_state
            .store(GROUP_EXIT_ACTIVE, Ordering::Release);
        Ok(ResGroupExitReservationBegin::Owner(reservation))
    }

    fn encode_slot(res: ResId, owner: u32) -> u64 {
        (owner as u64) | ((res.0 as u64) << 32)
    }

    fn decode_slot(val: u64) -> (ResId, u32) {
        let owner = (val & 0xFFFF_FFFF) as u32;
        let res = ResId::new((val >> 32) as u32);
        (res, owner)
    }

    fn encode_meta(generation: u16, key_id: u8, expiry: u32) -> u64 {
        (generation as u64) | ((key_id as u64) << 16) | ((expiry as u64) << 24)
    }

    fn decode_meta(val: u64) -> (u16, u8, u32) {
        let generation = (val & 0xFFFF) as u16;
        let key_id = ((val >> 16) & 0xFF) as u8;
        let expiry = ((val >> 24) & 0xFFFF_FFFF) as u32;
        (generation, key_id, expiry)
    }

    fn released_generation(old: u16) -> Option<u16> {
        match old {
            0 | u16::MAX => None,
            generation if generation == u16::MAX - 1 => Some(0),
            generation => generation.checked_add(1),
        }
    }

    fn next_live_generation(old: u16) -> Option<u16> {
        old.checked_add(1)
            .filter(|generation| *generation < u16::MAX)
    }

    /// Allocate one boot-local, nonzero, noncycling capability incarnation.
    /// Burn-on-reservation is intentional: rollback must never make an old
    /// authentication domain available to a later ResId lifecycle.
    fn allocate_incarnation(&self) -> Option<u64> {
        let mut current = self.next_incarnation.load(Ordering::Acquire);
        loop {
            if current == 0 || current == u64::MAX {
                return None;
            }
            match self.next_incarnation.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(current),
                Err(observed) => current = observed,
            }
        }
    }

    /// Allocate one noncycling acquisition identity for a compact contiguous
    /// dependency group. Epochs are burn-on-reservation so a rolled-back
    /// group can never be replayed as a later live custody instance.
    fn allocate_contiguous_group_epoch(&self) -> Option<u64> {
        let mut current = self.next_contiguous_group_epoch.load(Ordering::Acquire);
        loop {
            if current == 0 || current == u64::MAX {
                return None;
            }
            match self.next_contiguous_group_epoch.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(current),
                Err(observed) => current = observed,
            }
        }
    }

    fn try_insert_empty(
        &self,
        idx: usize,
        res: ResId,
        origin: ResIdentityOriginV1,
    ) -> Option<(u64, u64)> {
        if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
            return None;
        }
        let locked = Self::encode_slot(res, OWNER_LOCKED);
        if self.slots[idx]
            .compare_exchange(0, locked, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
            self.slots[idx].store(0, Ordering::Release);
            return None;
        }
        let Some(incarnation) = self.allocate_incarnation() else {
            self.slots[idx].store(0, Ordering::Release);
            return None;
        };
        let raw_meta = Self::encode_meta(1, 0, 0);
        self.origins[idx].store(origin as u8, Ordering::Release);
        self.incarnations[idx].store(incarnation, Ordering::Release);
        self.meta[idx].store(raw_meta, Ordering::Release);
        Some((raw_meta, incarnation))
    }

    fn try_replace_tombstone(
        &self,
        idx: usize,
        tombstone_slot: u64,
        res: ResId,
        origin: ResIdentityOriginV1,
    ) -> Option<(u64, u64)> {
        let (_, owner) = Self::decode_slot(tombstone_slot);
        if owner != 0
            || self.dependency_pins[idx].load(Ordering::Acquire) != 0
            || self.origins[idx].load(Ordering::Acquire) != ResIdentityOriginV1::Dynamic as u8
        {
            return None;
        }
        let tombstone_meta = self.meta[idx].load(Ordering::Acquire);
        let tombstone_incarnation = self.incarnations[idx].load(Ordering::Acquire);
        // Generation-zero retirement remains sticky until every generation-only
        // memory/group-exit witness carries incarnation. Reinitializing it to
        // generation one today would make stale physical-page plans match a
        // fresh lifecycle even though capability MACs are incarnation-safe.
        if Self::decode_meta(tombstone_meta).0 == 0 || tombstone_incarnation == 0 {
            return None;
        }
        let locked = Self::encode_slot(res, OWNER_LOCKED);
        if self.slots[idx]
            .compare_exchange(tombstone_slot, locked, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        if self.dependency_pins[idx].load(Ordering::Acquire) != 0
            || self.origins[idx].load(Ordering::Acquire) != ResIdentityOriginV1::Dynamic as u8
            || self.meta[idx].load(Ordering::Acquire) != tombstone_meta
            || self.incarnations[idx].load(Ordering::Acquire) != tombstone_incarnation
        {
            self.slots[idx].store(tombstone_slot, Ordering::Release);
            return None;
        }
        let Some(incarnation) = self.allocate_incarnation() else {
            self.slots[idx].store(tombstone_slot, Ordering::Release);
            return None;
        };
        let raw_meta = Self::encode_meta(1, 0, 0);
        self.origins[idx].store(origin as u8, Ordering::Release);
        self.incarnations[idx].store(incarnation, Ordering::Release);
        self.meta[idx].store(raw_meta, Ordering::Release);
        Some((raw_meta, incarnation))
    }

    pub(crate) fn claim_with_publication_custody(
        &self,
        res: ResId,
        pid: u32,
    ) -> Result<ResClaimPublicationCustodyV1<'_, N>, ClaimError> {
        self.claim_with_origin(res, pid, ResIdentityOriginV1::Dynamic)
    }

    #[cfg(any(test, target_arch = "x86_64"))]
    /// Register an exact identity discovered by the architecture's hardware
    /// inventory. Existing dynamic identities cannot be promoted, even after
    /// their allocator has returned the physical backing.
    pub(crate) fn register_unowned_hardware_identity(&self, res: ResId) -> Result<(), ClaimError> {
        if res.0 == 0 || res.ty() > 3 {
            return Err(ClaimError::Conflict(0));
        }
        self.claim_with_origin(res, 0, ResIdentityOriginV1::RegisteredHardware)?
            .complete_capability_publication();
        Ok(())
    }

    fn claim_with_origin(
        &self,
        res: ResId,
        pid: u32,
        origin: ResIdentityOriginV1,
    ) -> Result<ResClaimPublicationCustodyV1<'_, N>, ClaimError> {
        if pid == OWNER_LOCKED {
            return Err(ClaimError::Conflict(pid));
        }
        let operation = self
            .begin_owner_operation(&[pid])
            .map_err(|()| ClaimError::Fenced)?;
        let make_custody =
            |idx: usize, raw_meta: u64, incarnation: u64, disposition: ClaimDispositionV1| {
                ResClaimPublicationCustodyV1 {
                    table: self,
                    res,
                    idx,
                    publish_slot: Self::encode_slot(res, pid),
                    locked_slot: Self::encode_slot(res, OWNER_LOCKED),
                    raw_meta,
                    incarnation,
                    disposition,
                    _owner_operation: operation,
                    terminal: false,
                    _not_send_sync: PhantomData,
                }
            };
        let mut idx = Self::probe_start(res);
        let mut first_tombstone = None;
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                if let Some((tombstone_idx, tombstone_slot)) = first_tombstone
                    && let Some((raw_meta, incarnation)) =
                        self.try_replace_tombstone(tombstone_idx, tombstone_slot, res, origin)
                {
                    return Ok(make_custody(
                        tombstone_idx,
                        raw_meta,
                        incarnation,
                        ClaimDispositionV1::NewlyAcquired,
                    ));
                }
                if let Some((raw_meta, incarnation)) = self.try_insert_empty(idx, res, origin) {
                    return Ok(make_custody(
                        idx,
                        raw_meta,
                        incarnation,
                        ClaimDispositionV1::NewlyAcquired,
                    ));
                }
                // raced; retry probing
                idx = (idx + 1) % N;
                continue;
            }

            let (cur_res, cur_owner) = Self::decode_slot(val);
            if cur_res == res {
                if cur_owner == OWNER_LOCKED {
                    return Err(ClaimError::Conflict(OWNER_LOCKED));
                }
                if self.origins[idx].load(Ordering::Acquire) != origin as u8 {
                    return Err(ClaimError::Conflict(OWNER_LOCKED));
                }
                if cur_owner == pid {
                    if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                        return Err(ClaimError::Conflict(OWNER_LOCKED));
                    }
                    let locked = Self::encode_slot(res, OWNER_LOCKED);
                    if self.slots[idx]
                        .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        continue;
                    }
                    if self.dependency_pins[idx].load(Ordering::Acquire) != 0
                        || self.origins[idx].load(Ordering::Acquire) != origin as u8
                    {
                        self.slots[idx].store(val, Ordering::Release);
                        return Err(ClaimError::Conflict(OWNER_LOCKED));
                    }
                    let raw_meta = self.meta[idx].load(Ordering::Acquire);
                    let incarnation = self.incarnations[idx].load(Ordering::Acquire);
                    if Self::decode_meta(raw_meta).0 == 0 || incarnation == 0 {
                        self.slots[idx].store(val, Ordering::Release);
                        return Err(ClaimError::TableFull);
                    }
                    return Ok(make_custody(
                        idx,
                        raw_meta,
                        incarnation,
                        ClaimDispositionV1::AlreadyOwnedByCaller,
                    ));
                }
                if cur_owner == 0 {
                    if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                        return Err(ClaimError::Conflict(OWNER_LOCKED));
                    }
                    let prior_meta = self.meta[idx].load(Ordering::Acquire);
                    let prior_incarnation = self.incarnations[idx].load(Ordering::Acquire);
                    let (generation, _, _) = Self::decode_meta(prior_meta);
                    if generation == 0 || prior_incarnation == 0 {
                        return Err(ClaimError::TableFull);
                    }
                    let locked = Self::encode_slot(res, OWNER_LOCKED);
                    if self.slots[idx]
                        .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        if self.dependency_pins[idx].load(Ordering::Acquire) != 0
                            || self.origins[idx].load(Ordering::Acquire) != origin as u8
                        {
                            self.slots[idx].store(val, Ordering::Release);
                            return Err(ClaimError::Conflict(OWNER_LOCKED));
                        }
                        let locked_meta = self.meta[idx].load(Ordering::Acquire);
                        let locked_incarnation = self.incarnations[idx].load(Ordering::Acquire);
                        if locked_meta != prior_meta || locked_incarnation != prior_incarnation {
                            self.slots[idx].store(val, Ordering::Release);
                            return Err(ClaimError::TableFull);
                        }
                        let Some(incarnation) = self.allocate_incarnation() else {
                            self.slots[idx].store(val, Ordering::Release);
                            return Err(ClaimError::TableFull);
                        };
                        // A reclaim is a new authentication incarnation even
                        // when it reuses the same ResId/tombstone. The bounded
                        // generation may restart after retirement because the
                        // capability MAC is also bound to this noncycling u64.
                        let raw_meta = Self::encode_meta(generation, 0, 0);
                        self.incarnations[idx].store(incarnation, Ordering::Release);
                        self.meta[idx].store(raw_meta, Ordering::Release);
                        return Ok(make_custody(
                            idx,
                            raw_meta,
                            incarnation,
                            ClaimDispositionV1::NewlyAcquired,
                        ));
                    }
                    continue;
                }
                return Err(ClaimError::Conflict(cur_owner));
            }

            // Registered unowned hardware remains an inventory root. It must
            // not disappear when an unrelated dynamic identity collides.
            if cur_owner == 0
                && first_tombstone.is_none()
                && self.origins[idx].load(Ordering::Acquire) == ResIdentityOriginV1::Dynamic as u8
            {
                let tombstone_meta = self.meta[idx].load(Ordering::Acquire);
                let tombstone_incarnation = self.incarnations[idx].load(Ordering::Acquire);
                if Self::decode_meta(tombstone_meta).0 != 0 && tombstone_incarnation != 0 {
                    first_tombstone = Some((idx, val));
                }
            }

            idx = (idx + 1) % N;
        }
        if let Some((tombstone_idx, tombstone_slot)) = first_tombstone
            && let Some((raw_meta, incarnation)) =
                self.try_replace_tombstone(tombstone_idx, tombstone_slot, res, origin)
        {
            return Ok(make_custody(
                tombstone_idx,
                raw_meta,
                incarnation,
                ClaimDispositionV1::NewlyAcquired,
            ));
        }
        Err(ClaimError::TableFull)
    }

    /// Acquire one exact resource identity from an existing typed inventory.
    ///
    /// This is the only generic syscall-facing claim path for physical frames,
    /// IRQs, I/O ports, and MMIO identities.  It deliberately has no empty-slot
    /// insertion or colliding-tombstone replacement path: hardware discovery
    /// and architecture registration remain the sole identity creators.
    /// Existence or owner zero alone cannot attest that registration origin.
    #[allow(
        dead_code,
        reason = "the host lifecycle-core target omits architecture generic-claim adapters"
    )]
    pub(crate) fn claim_existing_with_publication_custody(
        &self,
        res: ResId,
        pid: u32,
    ) -> Result<ResClaimPublicationCustodyV1<'_, N>, ClaimExistingErrorV1> {
        if res.0 == 0 || res.ty() > 3 {
            return Err(ClaimExistingErrorV1::NotFound);
        }
        if pid == 0 || pid == OWNER_LOCKED {
            return Err(ClaimExistingErrorV1::Conflict(pid));
        }
        let operation = self
            .begin_owner_operation(&[pid])
            .map_err(|()| ClaimExistingErrorV1::Unavailable)?;
        let make_custody =
            |idx: usize, raw_meta: u64, incarnation: u64, disposition: ClaimDispositionV1| {
                ResClaimPublicationCustodyV1 {
                    table: self,
                    res,
                    idx,
                    publish_slot: Self::encode_slot(res, pid),
                    locked_slot: Self::encode_slot(res, OWNER_LOCKED),
                    raw_meta,
                    incarnation,
                    disposition,
                    _owner_operation: operation,
                    terminal: false,
                    _not_send_sync: PhantomData,
                }
            };

        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return Err(ClaimExistingErrorV1::NotFound);
            }

            let (cur_res, cur_owner) = Self::decode_slot(val);
            if cur_res != res {
                idx = (idx + 1) % N;
                continue;
            }
            if cur_owner == OWNER_LOCKED {
                return Err(ClaimExistingErrorV1::Unavailable);
            }
            if self.origins[idx].load(Ordering::Acquire)
                != ResIdentityOriginV1::RegisteredHardware as u8
            {
                return Err(ClaimExistingErrorV1::NotFound);
            }
            if cur_owner != 0 && cur_owner != pid {
                return Err(ClaimExistingErrorV1::Conflict(cur_owner));
            }
            if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                return Err(ClaimExistingErrorV1::Unavailable);
            }

            let prior_meta = self.meta[idx].load(Ordering::Acquire);
            let prior_incarnation = self.incarnations[idx].load(Ordering::Acquire);
            let (generation, _, _) = Self::decode_meta(prior_meta);
            if generation == 0 || prior_incarnation == 0 {
                return Err(ClaimExistingErrorV1::Unavailable);
            }

            let locked = Self::encode_slot(res, OWNER_LOCKED);
            if self.slots[idx]
                .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            if self.dependency_pins[idx].load(Ordering::Acquire) != 0
                || self.origins[idx].load(Ordering::Acquire)
                    != ResIdentityOriginV1::RegisteredHardware as u8
                || self.meta[idx].load(Ordering::Acquire) != prior_meta
                || self.incarnations[idx].load(Ordering::Acquire) != prior_incarnation
            {
                self.slots[idx].store(val, Ordering::Release);
                return Err(ClaimExistingErrorV1::Unavailable);
            }

            if cur_owner == pid {
                return Ok(make_custody(
                    idx,
                    prior_meta,
                    prior_incarnation,
                    ClaimDispositionV1::AlreadyOwnedByCaller,
                ));
            }

            let Some(incarnation) = self.allocate_incarnation() else {
                self.slots[idx].store(val, Ordering::Release);
                return Err(ClaimExistingErrorV1::Unavailable);
            };
            let raw_meta = Self::encode_meta(generation, 0, 0);
            self.incarnations[idx].store(incarnation, Ordering::Release);
            self.meta[idx].store(raw_meta, Ordering::Release);
            return Ok(make_custody(
                idx,
                raw_meta,
                incarnation,
                ClaimDispositionV1::NewlyAcquired,
            ));
        }

        Err(ClaimExistingErrorV1::NotFound)
    }

    pub(crate) fn claim_with_disposition(
        &self,
        res: ResId,
        pid: u32,
    ) -> Result<ClaimDispositionV1, ClaimError> {
        let custody = self.claim_with_publication_custody(res, pid)?;
        let disposition = custody.disposition();
        custody.complete_capability_publication();
        Ok(disposition)
    }

    pub fn claim(&self, res: ResId, pid: u32) -> Result<(), ClaimError> {
        self.claim_with_disposition(res, pid).map(|_| ())
    }

    pub fn release(&self, res: ResId, pid: u32) -> Result<(), ResTableError> {
        let _operation = self
            .begin_owner_operation(&[pid])
            .map_err(|()| ResTableError::Locked)?;
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return Err(ResTableError::NotFound);
            }
            let (cur_res, owner) = Self::decode_slot(val);
            if cur_res == res {
                if owner == OWNER_LOCKED {
                    return Err(ResTableError::Locked);
                }
                if owner != pid {
                    return Err(ResTableError::OwnerMismatch);
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    return Err(ResTableError::DependencyPinned);
                }

                let locked = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }

                let meta = self.meta[idx].load(Ordering::Acquire);
                let (generation, key_id, expiry) = Self::decode_meta(meta);
                let Some(bumped) = Self::released_generation(generation) else {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::GenerationExhausted);
                };
                self.meta[idx].store(Self::encode_meta(bumped, key_id, expiry), Ordering::Release);
                self.slots[idx].store(Self::encode_slot(res, 0), Ordering::Release);
                return Ok(());
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    /// Pin one exact live resource identity without acquiring mutation
    /// authority. Expiry is compared as opaque metadata; expiry policy remains
    /// the responsibility of the libOS operation that composes this mechanism.
    /// Capability paths use `pin_authority` so the caller cannot forget the
    /// incarnation post-check.
    fn pin_exact_meta(
        &self,
        res: ResId,
        expected: ResMeta,
    ) -> Result<ResOwnerReadPinV1<'_, N>, ResTableError> {
        if expected.owner == 0 || expected.owner == OWNER_LOCKED {
            return Err(ResTableError::OwnerMismatch);
        }
        if expected.generation == 0 {
            return Err(ResTableError::Race);
        }

        let owner_operation = self
            .begin_owner_operation(&[expected.owner])
            .map_err(|()| ResTableError::Locked)?;
        let expected_meta =
            Self::encode_meta(expected.generation, expected.key_id, expected.expiry);
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let original_slot = self.slots[idx].load(Ordering::Acquire);
            if original_slot == 0 {
                return Err(ResTableError::NotFound);
            }
            let (current_res, current_owner) = Self::decode_slot(original_slot);
            if current_res == res {
                if current_owner == OWNER_LOCKED {
                    return Err(ResTableError::Locked);
                }
                if current_owner != expected.owner {
                    return Err(ResTableError::OwnerMismatch);
                }
                if self.meta[idx].load(Ordering::Acquire) != expected_meta {
                    return Err(ResTableError::Race);
                }
                let incarnation = self.incarnations[idx].load(Ordering::Acquire);
                if incarnation == 0 {
                    return Err(ResTableError::Race);
                }

                let locked_slot = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(
                        original_slot,
                        locked_slot,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    return Err(ResTableError::Race);
                }

                // Every ordinary metadata writer first owns this exact slot
                // lock. Rechecking the raw word after CAS therefore seals the
                // complete generation/key/expiry tuple without a second lock.
                if self.meta[idx].load(Ordering::Acquire) != expected_meta
                    || self.incarnations[idx].load(Ordering::Acquire) != incarnation
                {
                    if self.slots[idx]
                        .compare_exchange(
                            locked_slot,
                            original_slot,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_err()
                    {
                        res_owner_read_pin_fail_stop();
                    }
                    return Err(ResTableError::Race);
                }

                return Ok(ResOwnerReadPinV1 {
                    table: self,
                    idx,
                    original_slot,
                    locked_slot,
                    raw_meta: expected_meta,
                    incarnation,
                    meta: expected,
                    _owner_operation: owner_operation,
                    _not_send_sync: PhantomData,
                });
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    pub fn reserve_generation(
        &self,
        res: ResId,
        pid: u32,
        expected_generation: u16,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        self.reserve_generation_for_owners(res, pid, expected_generation, &[pid], None)
    }

    #[allow(
        dead_code,
        reason = "host lifecycle-core library compiles RES without architecture capability adapters"
    )]
    pub(crate) fn pin_authority(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResOwnerReadPinV1<'_, N>, ResTableError> {
        let pin = self.pin_exact_meta(res, expected.meta)?;
        if !pin.matches_authority_exact(res, expected) {
            return Err(ResTableError::Race);
        }
        Ok(pin)
    }

    /// `pin_authority` for a caller that has changed nothing yet. `Err(true)`:
    /// only an exit elsewhere refused, so the same request may be made again.
    #[cfg(any(target_arch = "aarch64", test))]
    pub(crate) fn pin_authority_unless_closed(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResOwnerReadPinV1<'_, N>, bool> {
        let refusals = self.owner_fence_refusals();
        self.pin_authority(res, expected)
            .map_err(|_| self.owner_fence_refusals() != refusals)
    }

    fn contiguous_phys_page_resource(&self, base: ResId, offset: u32) -> Option<ResId> {
        if base.ty() != 0 {
            return None;
        }
        let pfn = base.payload().checked_add(offset)?;
        let resource = ResId::try_make(0, pfn)?;
        (resource.ty() == 0 && resource.payload() == pfn).then_some(resource)
    }

    fn live_contiguous_member_exact(
        &self,
        resource: ResId,
        exact_owner_full_pid: u32,
        require_dependency: bool,
    ) -> Result<(usize, u64, u64, [u8; 24]), ResTableError> {
        let mut idx = Self::probe_start(resource);
        for _ in 0..N {
            let slot = self.slots[idx].load(Ordering::Acquire);
            if slot == 0 {
                return Err(ResTableError::NotFound);
            }
            let (observed_resource, observed_owner) = Self::decode_slot(slot);
            if observed_resource == resource {
                if observed_owner == OWNER_LOCKED {
                    return Err(ResTableError::Locked);
                }
                if observed_owner != exact_owner_full_pid {
                    return Err(ResTableError::OwnerMismatch);
                }
                let raw_meta = self.meta[idx].load(Ordering::Acquire);
                let incarnation = self.incarnations[idx].load(Ordering::Acquire);
                let (generation, key_id, expiry) = Self::decode_meta(raw_meta);
                if generation == 0
                    || incarnation == 0
                    || (require_dependency
                        && self.dependency_pins[idx].load(Ordering::Acquire) == 0)
                {
                    return Err(ResTableError::Race);
                }
                let mut tuple = [0u8; 24];
                tuple[0..4].copy_from_slice(&resource.0.to_le_bytes());
                tuple[4..8].copy_from_slice(&exact_owner_full_pid.to_le_bytes());
                tuple[8..10].copy_from_slice(&generation.to_le_bytes());
                tuple[10] = key_id;
                // tuple[11] is the normative reserved0 byte and stays zero.
                tuple[12..16].copy_from_slice(&expiry.to_le_bytes());
                tuple[16..24].copy_from_slice(&incarnation.to_le_bytes());
                return Ok((idx, raw_meta, incarnation, tuple));
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    fn release_contiguous_member_dependency_exact(
        &self,
        resource: ResId,
        exact_owner_full_pid: u32,
    ) -> Result<(), ResTableError> {
        let (idx, _, _, _) =
            self.live_contiguous_member_exact(resource, exact_owner_full_pid, true)?;
        self.dependency_pins[idx]
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.checked_sub(1)
            })
            .map(|_| ())
            .map_err(|_| ResTableError::Race)
    }

    fn contiguous_group_authority_digest_exact(
        &self,
        base: ResId,
        page_count: u32,
        exact_owner_full_pid: u32,
        group_authority_epoch: u64,
        mut visit: impl FnMut([u8; 24]),
    ) -> Result<abi::proof::Digest256, ResTableError> {
        if page_count == 0
            || page_count as usize > N
            || exact_owner_full_pid == 0
            || exact_owner_full_pid == OWNER_LOCKED
            || group_authority_epoch == 0
            || self
                .contiguous_phys_page_resource(base, page_count - 1)
                .is_none()
        {
            return Err(ResTableError::Race);
        }
        let mut hasher = Sha256::new();
        hasher.update(RES_CONTIGUOUS_GROUP_AUTHORITY_DIGEST_DOMAIN_V1);
        hasher.update(base.0.to_le_bytes());
        hasher.update(page_count.to_le_bytes());
        hasher.update(exact_owner_full_pid.to_le_bytes());
        hasher.update(group_authority_epoch.to_le_bytes());
        for offset in 0..page_count {
            let resource = self
                .contiguous_phys_page_resource(base, offset)
                .ok_or(ResTableError::Race)?;
            let (_, _, _, tuple) =
                self.live_contiguous_member_exact(resource, exact_owner_full_pid, true)?;
            hasher.update(tuple);
            visit(tuple);
        }
        Ok(abi::proof::Digest256::from_bytes(hasher.finalize().into()))
    }

    fn release_contiguous_group_dependency_authority(
        &self,
        base: ResId,
        page_count: u32,
        exact_owner_full_pid: u32,
        group_authority_epoch: u64,
        group_authority_digest: abi::proof::Digest256,
    ) -> Result<(), ResTableError> {
        let operation = self
            .begin_owner_operation(&[exact_owner_full_pid])
            .map_err(|()| ResTableError::Locked)?;
        let observed = self.contiguous_group_authority_digest_exact(
            base,
            page_count,
            exact_owner_full_pid,
            group_authority_epoch,
            |_| {},
        )?;
        if observed != group_authority_digest {
            return Err(ResTableError::Race);
        }
        for offset in (0..page_count).rev() {
            let resource = self
                .contiguous_phys_page_resource(base, offset)
                .ok_or(ResTableError::Race)?;
            self.release_contiguous_member_dependency_exact(resource, exact_owner_full_pid)?;
        }
        drop(operation);
        Ok(())
    }

    fn claim_fresh_contiguous_member_dependency_exact(
        &self,
        resource: ResId,
        exact_owner_full_pid: u32,
        _operation: &ResOwnerOperationGuard<'_, N>,
    ) -> Result<[u8; 24], ResTableError> {
        let mut idx = Self::probe_start(resource);
        for _ in 0..N {
            let observed_slot = self.slots[idx].load(Ordering::Acquire);
            if observed_slot == 0 {
                let restore_meta = self.meta[idx].load(Ordering::Acquire);
                let restore_incarnation = self.incarnations[idx].load(Ordering::Acquire);
                let restore_origin = self.origins[idx].load(Ordering::Acquire);
                let Some((raw_meta, incarnation)) =
                    self.try_insert_empty(idx, resource, ResIdentityOriginV1::Dynamic)
                else {
                    idx = (idx + 1) % N;
                    continue;
                };
                if self.dependency_pins[idx]
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    self.meta[idx].store(restore_meta, Ordering::Release);
                    self.incarnations[idx].store(restore_incarnation, Ordering::Release);
                    self.origins[idx].store(restore_origin, Ordering::Release);
                    self.slots[idx].store(0, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }
                self.slots[idx].store(
                    Self::encode_slot(resource, exact_owner_full_pid),
                    Ordering::Release,
                );
                let (generation, key_id, expiry) = Self::decode_meta(raw_meta);
                let mut tuple = [0u8; 24];
                tuple[0..4].copy_from_slice(&resource.0.to_le_bytes());
                tuple[4..8].copy_from_slice(&exact_owner_full_pid.to_le_bytes());
                tuple[8..10].copy_from_slice(&generation.to_le_bytes());
                tuple[10] = key_id;
                tuple[12..16].copy_from_slice(&expiry.to_le_bytes());
                tuple[16..24].copy_from_slice(&incarnation.to_le_bytes());
                return Ok(tuple);
            }

            let (observed_resource, observed_owner) = Self::decode_slot(observed_slot);
            if observed_resource == resource {
                if observed_owner == OWNER_LOCKED {
                    return Err(ResTableError::Locked);
                }
                // Fresh allocator backing cannot consume a separately
                // registered hardware identity with the same numeric PFN.
                if self.origins[idx].load(Ordering::Acquire) != ResIdentityOriginV1::Dynamic as u8 {
                    return Err(ResTableError::Race);
                }
                // `NewlyAcquired` is mandatory: already-owned pages, even by
                // the requested owner, cannot become endpoint allocation
                // authority.
                if observed_owner != 0 {
                    return Err(ResTableError::OwnerMismatch);
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    return Err(ResTableError::DependencyPinned);
                }
                let original_meta = self.meta[idx].load(Ordering::Acquire);
                let original_incarnation = self.incarnations[idx].load(Ordering::Acquire);
                let (generation, _, _) = Self::decode_meta(original_meta);
                if generation == 0 || original_incarnation == 0 {
                    return Err(ResTableError::Race);
                }
                let locked_slot = Self::encode_slot(resource, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(
                        observed_slot,
                        locked_slot,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    return Err(ResTableError::Race);
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0
                    || self.origins[idx].load(Ordering::Acquire)
                        != ResIdentityOriginV1::Dynamic as u8
                    || self.meta[idx].load(Ordering::Acquire) != original_meta
                    || self.incarnations[idx].load(Ordering::Acquire) != original_incarnation
                {
                    self.slots[idx].store(observed_slot, Ordering::Release);
                    return Err(ResTableError::Race);
                }
                let Some(incarnation) = self.allocate_incarnation() else {
                    self.slots[idx].store(observed_slot, Ordering::Release);
                    return Err(ResTableError::GenerationExhausted);
                };
                let raw_meta = Self::encode_meta(generation, 0, 0);
                self.incarnations[idx].store(incarnation, Ordering::Release);
                self.meta[idx].store(raw_meta, Ordering::Release);
                if self.dependency_pins[idx]
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    self.meta[idx].store(original_meta, Ordering::Release);
                    self.incarnations[idx].store(original_incarnation, Ordering::Release);
                    self.slots[idx].store(observed_slot, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }
                self.slots[idx].store(
                    Self::encode_slot(resource, exact_owner_full_pid),
                    Ordering::Release,
                );
                let mut tuple = [0u8; 24];
                tuple[0..4].copy_from_slice(&resource.0.to_le_bytes());
                tuple[4..8].copy_from_slice(&exact_owner_full_pid.to_le_bytes());
                tuple[8..10].copy_from_slice(&generation.to_le_bytes());
                tuple[16..24].copy_from_slice(&incarnation.to_le_bytes());
                return Ok(tuple);
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    fn retire_fresh_contiguous_member_dependency_exact(
        &self,
        resource: ResId,
        exact_owner_full_pid: u32,
        _operation: &ResOwnerOperationGuard<'_, N>,
    ) -> Result<(), ResTableError> {
        let (idx, raw_meta, incarnation, _) =
            self.live_contiguous_member_exact(resource, exact_owner_full_pid, true)?;
        if self.dependency_pins[idx].load(Ordering::Acquire) != 1 {
            return Err(ResTableError::DependencyPinned);
        }
        let (generation, key_id, expiry) = Self::decode_meta(raw_meta);
        let released_generation =
            Self::released_generation(generation).ok_or(ResTableError::GenerationExhausted)?;
        let published_slot = Self::encode_slot(resource, exact_owner_full_pid);
        let locked_slot = Self::encode_slot(resource, OWNER_LOCKED);
        self.slots[idx]
            .compare_exchange(
                published_slot,
                locked_slot,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ResTableError::Race)?;
        if self.meta[idx].load(Ordering::Acquire) != raw_meta
            || self.incarnations[idx].load(Ordering::Acquire) != incarnation
            || self.dependency_pins[idx]
                .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.slots[idx].store(published_slot, Ordering::Release);
            return Err(ResTableError::Race);
        }
        self.meta[idx].store(
            Self::encode_meta(released_generation, key_id, expiry),
            Ordering::Release,
        );
        self.slots[idx].store(Self::encode_slot(resource, 0), Ordering::Release);
        Ok(())
    }

    fn rollback_fresh_contiguous_member_prefix_exact(
        &self,
        base: ResId,
        claimed_count: u32,
        exact_owner_full_pid: u32,
        operation: &ResOwnerOperationGuard<'_, N>,
    ) {
        for offset in (0..claimed_count).rev() {
            let Some(resource) = self.contiguous_phys_page_resource(base, offset) else {
                res_contiguous_group_dependency_pin_fail_stop();
            };
            if self
                .retire_fresh_contiguous_member_dependency_exact(
                    resource,
                    exact_owner_full_pid,
                    operation,
                )
                .is_err()
            {
                res_contiguous_group_dependency_pin_fail_stop();
            }
        }
    }

    /// Freshly claim and dependency-pin one consecutive PHYS_PAGE RES group.
    ///
    /// Any already-live member (including the same owner) rejects the complete
    /// group. A completed prefix is retired in reverse order on every later
    /// failure, and no caller-provided authority tuple or digest is accepted.
    pub(crate) fn claim_fresh_contiguous_group_dependency_authority(
        &self,
        base: ResId,
        page_count: u32,
        exact_owner_full_pid: u32,
    ) -> Result<ResContiguousFreshGroupCustodyV1<'_, N>, ResTableError> {
        if page_count == 0
            || page_count as usize > N
            || exact_owner_full_pid == 0
            || exact_owner_full_pid == OWNER_LOCKED
            || self
                .contiguous_phys_page_resource(base, page_count - 1)
                .is_none()
        {
            return Err(ResTableError::Race);
        }
        let operation = self
            .begin_owner_operation(&[exact_owner_full_pid])
            .map_err(|()| ResTableError::Locked)?;
        let group_authority_epoch = self
            .allocate_contiguous_group_epoch()
            .ok_or(ResTableError::GenerationExhausted)?;
        let mut hasher = Sha256::new();
        hasher.update(RES_CONTIGUOUS_GROUP_AUTHORITY_DIGEST_DOMAIN_V1);
        hasher.update(base.0.to_le_bytes());
        hasher.update(page_count.to_le_bytes());
        hasher.update(exact_owner_full_pid.to_le_bytes());
        hasher.update(group_authority_epoch.to_le_bytes());
        let mut claimed_count = 0u32;
        for offset in 0..page_count {
            let resource = self
                .contiguous_phys_page_resource(base, offset)
                .ok_or(ResTableError::Race)?;
            match self.claim_fresh_contiguous_member_dependency_exact(
                resource,
                exact_owner_full_pid,
                &operation,
            ) {
                Ok(tuple) => {
                    hasher.update(tuple);
                    claimed_count += 1;
                }
                Err(error) => {
                    self.rollback_fresh_contiguous_member_prefix_exact(
                        base,
                        claimed_count,
                        exact_owner_full_pid,
                        &operation,
                    );
                    return Err(error);
                }
            }
        }
        let group_authority_digest = abi::proof::Digest256::from_bytes(hasher.finalize().into());
        drop(operation);
        Ok(ResContiguousFreshGroupCustodyV1 {
            group: ManuallyDrop::new(ResContiguousGroupDependencyPinV1 {
                table: self,
                base,
                page_count,
                exact_owner_full_pid,
                group_authority_epoch,
                group_authority_digest,
                active: true,
                _not_send_sync: PhantomData,
            }),
            terminal: false,
        })
    }

    fn retire_fresh_contiguous_group_dependency_authority(
        &self,
        base: ResId,
        page_count: u32,
        exact_owner_full_pid: u32,
        group_authority_epoch: u64,
        group_authority_digest: abi::proof::Digest256,
    ) -> Result<(), ResTableError> {
        let operation = self
            .begin_owner_operation(&[exact_owner_full_pid])
            .map_err(|()| ResTableError::Locked)?;
        let observed = self.contiguous_group_authority_digest_exact(
            base,
            page_count,
            exact_owner_full_pid,
            group_authority_epoch,
            |_| {},
        )?;
        if observed != group_authority_digest {
            return Err(ResTableError::Race);
        }
        for offset in (0..page_count).rev() {
            let resource = self
                .contiguous_phys_page_resource(base, offset)
                .ok_or(ResTableError::Race)?;
            self.retire_fresh_contiguous_member_dependency_exact(
                resource,
                exact_owner_full_pid,
                &operation,
            )?;
        }
        drop(operation);
        Ok(())
    }

    /// Acquire a long-lived, resource-local dependency on one exact authority.
    /// The temporary owner-operation guard is released before this function
    /// returns; subsequent exclusion is scoped to this slot's dependency count.
    #[allow(
        dead_code,
        reason = "explicit dependency-pin acquisition is a contract mechanism not used by the host lifecycle-core adapter"
    )]
    pub(crate) fn pin_dependency_authority(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResDependencyPinV1<'_, N>, ResTableError> {
        if expected.meta.owner == 0
            || expected.meta.owner == OWNER_LOCKED
            || expected.meta.generation == 0
            || expected.incarnation == 0
        {
            return Err(ResTableError::OwnerMismatch);
        }
        let _operation = self
            .begin_owner_operation(&[expected.meta.owner])
            .map_err(|()| ResTableError::Locked)?;
        let expected_meta = Self::encode_meta(
            expected.meta.generation,
            expected.meta.key_id,
            expected.meta.expiry,
        );
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let original_slot = self.slots[idx].load(Ordering::Acquire);
            if original_slot == 0 {
                return Err(ResTableError::NotFound);
            }
            let (current_res, current_owner) = Self::decode_slot(original_slot);
            if current_res == res {
                if current_owner == OWNER_LOCKED {
                    return Err(ResTableError::Locked);
                }
                if current_owner != expected.meta.owner {
                    return Err(ResTableError::OwnerMismatch);
                }
                if self.meta[idx].load(Ordering::Acquire) != expected_meta
                    || self.incarnations[idx].load(Ordering::Acquire) != expected.incarnation
                {
                    return Err(ResTableError::Race);
                }
                let locked_slot = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(
                        original_slot,
                        locked_slot,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    continue;
                }
                if self.meta[idx].load(Ordering::Acquire) != expected_meta
                    || self.incarnations[idx].load(Ordering::Acquire) != expected.incarnation
                    || self.dependency_pins[idx]
                        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                            count.checked_add(1)
                        })
                        .is_err()
                {
                    self.slots[idx].store(original_slot, Ordering::Release);
                    return Err(ResTableError::Race);
                }
                self.slots[idx].store(original_slot, Ordering::Release);
                return Ok(ResDependencyPinV1 {
                    table: self,
                    res,
                    idx,
                    raw_meta: expected_meta,
                    incarnation: expected.incarnation,
                    owner: expected.meta.owner,
                    active: true,
                });
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without architecture revoke adapters"
    )]
    pub(crate) fn reserve_authority(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        let guard = self.reserve_generation(res, expected.meta.owner, expected.meta.generation)?;
        if !guard.matches_authority_exact(res, expected) {
            return Err(ResTableError::Race);
        }
        Ok(guard)
    }

    /// `reserve_authority` for a caller that is past the point where it could
    /// report a refusal. An exit elsewhere refuses every owner for about a
    /// millisecond while it installs its fence; it waits for nobody meanwhile,
    /// so asking again ends by itself. The bound only keeps a table that never
    /// opens from hiding as an endless loop.
    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without architecture revoke adapters"
    )]
    pub(crate) fn reserve_authority_outlasting_an_exit(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        const POLLS: u32 = 1 << 24;
        for _ in 0..POLLS {
            match self.reserve_authority(res, expected) {
                Err(ResTableError::Locked) => core::hint::spin_loop(),
                answer => return answer,
            }
        }
        self.reserve_authority(res, expected)
    }

    pub fn reserve_generation_transfer(
        &self,
        res: ResId,
        pid: u32,
        successor_pid: u32,
        expected_generation: u16,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        if pid == 0 || pid == OWNER_LOCKED || successor_pid == 0 || successor_pid == OWNER_LOCKED {
            return Err(ResTableError::OwnerMismatch);
        }
        self.reserve_generation_for_owners(
            res,
            pid,
            expected_generation,
            &[pid, successor_pid],
            Some(successor_pid),
        )
    }

    #[allow(
        dead_code,
        reason = "host lifecycle-core library compiles RES without architecture capability adapters"
    )]
    pub(crate) fn reserve_authority_transfer(
        &self,
        res: ResId,
        expected: ResAuthoritySnapshotV1,
        successor_pid: u32,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        let guard = self.reserve_generation_transfer(
            res,
            expected.meta.owner,
            successor_pid,
            expected.meta.generation,
        )?;
        if !guard.matches_authority_transfer_exact(res, expected, successor_pid) {
            return Err(ResTableError::Race);
        }
        Ok(guard)
    }

    fn reserve_generation_for_owners(
        &self,
        res: ResId,
        pid: u32,
        expected_generation: u16,
        operation_owners: &[u32],
        transfer_successor_pid: Option<u32>,
    ) -> Result<ResGenerationGuard<'_, N>, ResTableError> {
        if expected_generation == 0 {
            return Err(ResTableError::Race);
        }
        let operation = self
            .begin_owner_operation(operation_owners)
            .map_err(|()| ResTableError::Locked)?;
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return Err(ResTableError::NotFound);
            }
            let (cur_res, owner) = Self::decode_slot(val);
            if cur_res == res {
                if owner == OWNER_LOCKED {
                    continue;
                }
                if owner != pid {
                    return Err(ResTableError::OwnerMismatch);
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    return Err(ResTableError::DependencyPinned);
                }
                let before = self.meta[idx].load(Ordering::Acquire);
                let incarnation = self.incarnations[idx].load(Ordering::Acquire);
                let (generation, key_id, expiry) = Self::decode_meta(before);
                if generation != expected_generation || incarnation == 0 {
                    return Err(ResTableError::Race);
                }
                if Self::released_generation(generation).is_none() {
                    return Err(ResTableError::GenerationExhausted);
                }
                let locked = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }
                let after = self.meta[idx].load(Ordering::Acquire);
                let (locked_generation, locked_key_id, locked_expiry) = Self::decode_meta(after);
                if locked_generation != expected_generation
                    || locked_key_id != key_id
                    || locked_expiry != expiry
                    || self.incarnations[idx].load(Ordering::Acquire) != incarnation
                {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::Race);
                }
                return Ok(ResGenerationGuard {
                    table: self,
                    idx,
                    original_slot: val,
                    meta: ResMeta {
                        owner: pid,
                        generation: locked_generation,
                        key_id: locked_key_id,
                        expiry: locked_expiry,
                    },
                    incarnation,
                    transfer_successor_pid,
                    owner_operation: Some(operation),
                    committed: false,
                });
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    pub fn transfer(&self, res: ResId, from: u32, to: u32) -> Result<(), ResTableError> {
        if from == 0 || from == OWNER_LOCKED || to == 0 || to == OWNER_LOCKED {
            return Err(ResTableError::OwnerMismatch);
        }
        let _operation = self
            .begin_owner_operation(&[from, to])
            .map_err(|()| ResTableError::Locked)?;
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return Err(ResTableError::NotFound);
            }
            let (cur_res, owner) = Self::decode_slot(val);
            if cur_res == res {
                if owner == OWNER_LOCKED || owner != from {
                    return Err(if owner == OWNER_LOCKED {
                        ResTableError::Locked
                    } else {
                        ResTableError::OwnerMismatch
                    });
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    return Err(ResTableError::DependencyPinned);
                }
                let locked = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }
                self.slots[idx].store(Self::encode_slot(res, to), Ordering::Release);
                return Ok(());
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    pub fn owner_of(&self, res: ResId) -> Option<u32> {
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return None;
            }
            let (cur_res, owner) = Self::decode_slot(val);
            if cur_res == res {
                return Some(owner);
            }
            idx = (idx + 1) % N;
        }
        None
    }

    /// Whether the row of `res` has named its last owner.
    ///
    /// A row counts at most 65,534 owners and is never started again: whoever
    /// remembers only a generation would take the next owner for the old one.
    #[cfg_attr(not(any(test, target_os = "none")), allow(dead_code))]
    pub(crate) fn row_is_spent(&self, res: ResId) -> bool {
        self.meta_of(res)
            .is_some_and(|meta| meta.owner == 0 && meta.generation == 0)
    }

    pub fn meta_of(&self, res: ResId) -> Option<ResMeta> {
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return None;
            }
            let (cur_res, owner) = Self::decode_slot(val);
            if cur_res == res {
                let meta = self.meta[idx].load(Ordering::Acquire);
                let (generation, key_id, expiry) = Self::decode_meta(meta);
                return Some(ResMeta {
                    owner,
                    generation,
                    key_id,
                    expiry,
                });
            }
            idx = (idx + 1) % N;
        }
        None
    }

    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without the kernel capability adapter"
    )]
    fn authority_snapshot_for_auth(&self, res: ResId) -> Option<ResAuthoritySnapshotV1> {
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let slot_before = self.slots[idx].load(Ordering::Acquire);
            if slot_before == 0 {
                return None;
            }
            let (cur_res, owner) = Self::decode_slot(slot_before);
            if cur_res == res {
                if owner == 0 {
                    return None;
                }
                let raw_meta = self.meta[idx].load(Ordering::Acquire);
                let incarnation = self.incarnations[idx].load(Ordering::Acquire);
                let slot_after = self.slots[idx].load(Ordering::Acquire);
                if slot_after != slot_before
                    || self.meta[idx].load(Ordering::Acquire) != raw_meta
                    || self.incarnations[idx].load(Ordering::Acquire) != incarnation
                    || incarnation == 0
                {
                    return None;
                }
                let (generation, key_id, expiry) = Self::decode_meta(raw_meta);
                if generation == 0 {
                    return None;
                }
                return Some(ResAuthoritySnapshotV1 {
                    meta: ResMeta {
                        owner,
                        generation,
                        key_id,
                        expiry,
                    },
                    incarnation,
                });
            }
            idx = (idx + 1) % N;
        }
        None
    }

    /// Snapshot one live, unlocked authentication incarnation for a coupled
    /// RES/CapTable operation. A caller must subsequently bind the snapshot to
    /// an exact slot guard before mutating either table.
    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without architecture revoke/grant adapters"
    )]
    pub(crate) fn authority_snapshot_of(&self, res: ResId) -> Option<ResAuthoritySnapshotV1> {
        self.mutation_snapshot_of(res).ok()
    }

    /// Only an observed lock on this exact resource denotes contention.
    /// An absent, unstable or retired snapshot remains unavailable.
    pub(crate) fn mutation_snapshot_of(
        &self,
        res: ResId,
    ) -> Result<ResAuthoritySnapshotV1, ResTableError> {
        let Some(snapshot) = self.authority_snapshot_for_auth(res) else {
            return Err(ResTableError::NotFound);
        };
        if snapshot.meta.owner == OWNER_LOCKED {
            return Err(ResTableError::Locked);
        }
        Ok(snapshot)
    }

    /// Resolve authentication material for mint/verify, including a slot held
    /// by an exact linear owner. Owner is intentionally not compared because
    /// capability MACs bind resource identity and incarnation, not ownership.
    #[allow(
        dead_code,
        reason = "the host lifecycle-core library compiles RES without the kernel capability adapter"
    )]
    pub(crate) fn authentication_snapshot_of(&self, res: ResId) -> Option<ResAuthoritySnapshotV1> {
        self.authority_snapshot_for_auth(res)
    }

    pub fn rotate_meta(
        &self,
        res: ResId,
        owner: u32,
        key_id: u8,
        expiry: u32,
    ) -> Result<ResMeta, ResTableError> {
        let _operation = self
            .begin_owner_operation(&[owner])
            .map_err(|()| ResTableError::Locked)?;
        let mut idx = Self::probe_start(res);
        for _ in 0..N {
            let val = self.slots[idx].load(Ordering::Acquire);
            if val == 0 {
                return Err(ResTableError::NotFound);
            }
            let (cur_res, cur_owner) = Self::decode_slot(val);
            if cur_res == res {
                if cur_owner == OWNER_LOCKED || cur_owner != owner {
                    return Err(if cur_owner == OWNER_LOCKED {
                        ResTableError::Locked
                    } else {
                        ResTableError::OwnerMismatch
                    });
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    return Err(ResTableError::DependencyPinned);
                }
                let locked = Self::encode_slot(res, OWNER_LOCKED);
                if self.slots[idx]
                    .compare_exchange(val, locked, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    continue;
                }
                if self.dependency_pins[idx].load(Ordering::Acquire) != 0 {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::DependencyPinned);
                }
                let meta = self.meta[idx].load(Ordering::Acquire);
                let (generation, _old_key_id, _old_expiry) = Self::decode_meta(meta);
                let Some(bumped) = Self::next_live_generation(generation) else {
                    self.slots[idx].store(val, Ordering::Release);
                    return Err(ResTableError::GenerationExhausted);
                };
                self.meta[idx].store(Self::encode_meta(bumped, key_id, expiry), Ordering::Release);
                self.slots[idx].store(val, Ordering::Release);
                return Ok(ResMeta {
                    owner: cur_owner,
                    generation: bumped,
                    key_id,
                    expiry,
                });
            }
            idx = (idx + 1) % N;
        }
        Err(ResTableError::NotFound)
    }

    /// Release all resources currently owned by `pid` (owner=0 + generation++).
    /// Returns the number of slots updated.
    pub fn release_owned_by_strict(&self, pid: u32) -> Result<u32, ResTableError> {
        if pid == 0 || pid == OWNER_LOCKED {
            return Ok(0);
        }
        match self
            .begin_group_exit_reservation(&[pid])
            .map_err(|error| match error {
                ResGroupExitReservationError::Busy => ResTableError::Locked,
                ResGroupExitReservationError::GenerationExhausted => {
                    ResTableError::GenerationExhausted
                }
                ResGroupExitReservationError::DependencyPinned => ResTableError::DependencyPinned,
                _ => ResTableError::Race,
            })? {
            ResGroupExitReservationBegin::Owner(reservation) => {
                let committed = reservation.commit_release_for_reversible_release();
                Ok(u32::try_from(committed.released).unwrap_or(u32::MAX))
            }
            ResGroupExitReservationBegin::Replay(_) => Err(ResTableError::Locked),
        }
    }

    /// Rotate key_id / expiry for all resources currently owned by `pid`.
    /// Each updated slot also bumps generation to invalidate stale tokens.
    pub fn rotate_owned_by(&self, pid: u32, key_id: u8, expiry: u32) -> Result<u32, ResTableError> {
        if pid == 0 || pid == OWNER_LOCKED {
            return Ok(0);
        }
        match self
            .begin_group_exit_reservation(&[pid])
            .map_err(|error| match error {
                ResGroupExitReservationError::Busy => ResTableError::Locked,
                ResGroupExitReservationError::GenerationExhausted => {
                    ResTableError::GenerationExhausted
                }
                ResGroupExitReservationError::DependencyPinned => ResTableError::DependencyPinned,
                _ => ResTableError::Race,
            })? {
            ResGroupExitReservationBegin::Owner(reservation) => {
                let committed =
                    reservation
                        .commit_rotate(key_id, expiry)
                        .map_err(|error| match error {
                            ResGroupExitReservationError::GenerationExhausted => {
                                ResTableError::GenerationExhausted
                            }
                            ResGroupExitReservationError::DependencyPinned => {
                                ResTableError::DependencyPinned
                            }
                            _ => ResTableError::Race,
                        })?;
                Ok(u32::try_from(committed.rotated).unwrap_or(u32::MAX))
            }
            ResGroupExitReservationBegin::Replay(_) => Err(ResTableError::Locked),
        }
    }
}

impl<const N: usize> Default for ResTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Observe storage identity without granting authentication authority.
    ///
    /// Production authority snapshots intentionally reject owner-zero
    /// inventory entries and tombstones. These tests still need to prove that
    /// existing-only lookup and rollback preserve their exact stored
    /// incarnation, so they inspect the private table state directly.
    fn stored_slot_state_for_test<const N: usize>(
        table: &ResTable<N>,
        res: ResId,
    ) -> Option<(ResMeta, u64)> {
        let mut idx = ResTable::<N>::probe_start(res);
        for _ in 0..N {
            let slot_before = table.slots[idx].load(Ordering::Acquire);
            if slot_before == 0 {
                return None;
            }
            let (stored_res, owner) = ResTable::<N>::decode_slot(slot_before);
            if stored_res == res {
                let raw_meta = table.meta[idx].load(Ordering::Acquire);
                let incarnation = table.incarnations[idx].load(Ordering::Acquire);
                if table.slots[idx].load(Ordering::Acquire) != slot_before
                    || table.meta[idx].load(Ordering::Acquire) != raw_meta
                    || table.incarnations[idx].load(Ordering::Acquire) != incarnation
                {
                    return None;
                }
                let (generation, key_id, expiry) = ResTable::<N>::decode_meta(raw_meta);
                return Some((
                    ResMeta {
                        owner,
                        generation,
                        key_id,
                        expiry,
                    },
                    incarnation,
                ));
            }
            idx = (idx + 1) % N;
        }
        None
    }

    #[test]
    fn global_inventory_multiplexes_four_page_sets_without_widening_owner_authority() {
        static TABLE: ResTable<RES_TABLE_SIZE> = ResTable::new();
        // Four independent 64 MiB page sets exceed the former global 64 MiB
        // ceiling. These are capacity fixtures, not minted runtime tokens.
        const PAGES_PER_OWNER: usize = 16_384;
        const REQUIRED_PAGES: usize = 4 * PAGES_PER_OWNER;
        let resource = |index: usize| ResId::make(0, 0x10000 + index as u32);
        let owner = |index: usize| 1 + (index / PAGES_PER_OWNER) as u32;
        let first = resource(0);
        let claim = TABLE
            .claim_with_publication_custody(first, owner(0))
            .unwrap();
        let before = claim
            .newly_acquired_authority_exact(first, owner(0))
            .unwrap();
        let pin = claim.complete_publication_with_dependency_pin();
        // Fill any additional configured headroom before testing real
        // exhaustion; changing the bound must not weaken the negative case.
        for index in 1..REQUIRED_PAGES.max(RES_TABLE_SIZE) {
            TABLE
                .claim(resource(index), owner(index))
                .expect("global inventory must hold concurrent independent page sets");
        }
        let extra = resource(RES_TABLE_SIZE);
        assert_eq!(TABLE.claim(extra, 9), Err(ClaimError::TableFull));
        assert_eq!(TABLE.authority_snapshot_of(first), Some(before));
        assert_eq!(
            TABLE.release(first, owner(0)),
            Err(ResTableError::DependencyPinned)
        );
        assert!(pin.matches_authority_exact(first, before));
        drop(pin);
        TABLE.release(first, owner(0)).unwrap();
        TABLE
            .claim(extra, 9)
            .expect("only the released slot is reusable");
        let replacement = TABLE.authority_snapshot_of(extra).unwrap();
        assert_eq!(replacement.meta.owner, 9);
        assert!(replacement.incarnation > before.incarnation);
        assert!(TABLE.authority_snapshot_of(first).is_none());
        assert!(TABLE.reserve_authority(extra, before).is_err());
        for index in 1..RES_TABLE_SIZE {
            let retained = TABLE.authority_snapshot_of(resource(index)).unwrap();
            assert_eq!(retained.meta.owner, owner(index));
            assert_eq!(retained.meta.generation, 1);
            assert_eq!(retained.incarnation, index as u64 + 1);
        }
        assert_eq!(
            TABLE.claim(resource(RES_TABLE_SIZE + 1), 9),
            Err(ClaimError::TableFull)
        );
    }

    #[test]
    fn page_transaction_snapshot_distinguishes_held_absent_and_replaced_slots() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0, 0x0a41_1021);
        let owner = 0xa412;
        assert_eq!(
            TABLE.mutation_snapshot_of(res),
            Err(ResTableError::NotFound)
        );
        TABLE.claim(res, owner).unwrap();
        let before = TABLE.mutation_snapshot_of(res).unwrap();
        let held = TABLE.reserve_authority(res, before).unwrap();
        assert_eq!(TABLE.mutation_snapshot_of(res), Err(ResTableError::Locked));
        assert!(TABLE.authority_snapshot_of(res).is_none());
        assert_eq!(
            TABLE.pin_dependency_authority(res, before).err(),
            Some(ResTableError::Locked)
        );
        drop(held);
        assert_eq!(TABLE.mutation_snapshot_of(res), Ok(before));
        TABLE.release(res, owner).unwrap();
        assert_eq!(
            TABLE.mutation_snapshot_of(res),
            Err(ResTableError::NotFound)
        );
        TABLE.claim(res, owner).unwrap();
        assert_ne!(TABLE.mutation_snapshot_of(res), Ok(before));
        assert_eq!(
            TABLE.pin_dependency_authority(res, before).err(),
            Some(ResTableError::Race)
        );
        TABLE.release(res, owner).unwrap();
    }

    #[test]
    fn exact_dependency_pin_blocks_every_writer_and_group_exit_mutation_zero() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0, 0x0A41_1001);
        let owner = 0xA411;
        let successor = 0xA412;
        let claim = TABLE
            .claim_with_publication_custody(res, owner)
            .expect("fresh dependency authority");
        let authority = claim
            .newly_acquired_authority_exact(res, owner)
            .expect("fresh exact authority");
        let pin = claim.complete_publication_with_dependency_pin();
        assert!(pin.matches_authority_exact(res, authority));

        assert_eq!(
            TABLE.claim_with_publication_custody(res, owner).err(),
            Some(ClaimError::Conflict(OWNER_LOCKED))
        );
        assert_eq!(
            TABLE.release(res, owner),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            TABLE.reserve_authority(res, authority).err(),
            Some(ResTableError::DependencyPinned)
        );
        assert_eq!(
            TABLE.transfer(res, owner, successor),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            TABLE.rotate_meta(res, owner, 4, 17),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            TABLE.release_owned_by_strict(owner),
            Err(ResTableError::DependencyPinned)
        );
        assert_eq!(
            TABLE.rotate_owned_by(owner, 5, 19),
            Err(ResTableError::DependencyPinned)
        );
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::DependencyPinned)
        ));
        assert_eq!(TABLE.owner_of(res), Some(owner));
        assert_eq!(TABLE.authority_snapshot_of(res), Some(authority));

        drop(pin);
        TABLE.release(res, owner).expect("drop exact dependency");
    }

    #[test]
    fn phase_read_pin_coexists_with_two_dependencies_and_preserves_exact_authority() {
        let table = ResTable::<16>::new();
        let owner = 0xA441;
        let res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, owner);
        table.claim(res, owner).expect("actual Root resource");
        table.rotate_meta(res, owner, 0x41, 7).unwrap();
        let authority = table.authority_snapshot_of(res).unwrap();
        let first = table.pin_dependency_authority(res, authority).unwrap();
        let second = table.pin_dependency_authority(res, authority).unwrap();
        let index = ResTable::<16>::probe_start(res);
        let original_slot = table.slots[index].load(Ordering::Acquire);
        let original_meta = table.meta[index].load(Ordering::Acquire);
        let original_incarnation = table.incarnations[index].load(Ordering::Acquire);
        let assert_unchanged = || {
            assert_eq!(table.slots[index].load(Ordering::Acquire), original_slot);
            assert_eq!(table.meta[index].load(Ordering::Acquire), original_meta);
            assert_eq!(
                table.incarnations[index].load(Ordering::Acquire),
                original_incarnation
            );
            assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 2);
            assert_eq!(table.active_owner_operations.load(Ordering::Acquire), 0);
            assert!(first.matches_authority_exact(res, authority));
            assert!(second.matches_authority_exact(res, authority));
        };
        for wrong in [
            ResAuthoritySnapshotV1 {
                meta: ResMeta {
                    owner: owner + 1,
                    ..authority.meta
                },
                ..authority
            },
            ResAuthoritySnapshotV1 {
                meta: ResMeta {
                    generation: authority.meta.generation + 1,
                    ..authority.meta
                },
                ..authority
            },
            ResAuthoritySnapshotV1 {
                meta: ResMeta {
                    key_id: authority.meta.key_id.wrapping_add(1),
                    ..authority.meta
                },
                ..authority
            },
            ResAuthoritySnapshotV1 {
                meta: ResMeta {
                    expiry: authority.meta.expiry.wrapping_add(1),
                    ..authority.meta
                },
                ..authority
            },
            ResAuthoritySnapshotV1 {
                incarnation: authority.incarnation + 1,
                ..authority
            },
        ] {
            assert!(table.pin_authority(res, wrong).is_err());
            assert_unchanged();
        }
        // The former retirement reservation remains prohibited, unchanged.
        assert_eq!(
            table.reserve_authority(res, authority).err(),
            Some(ResTableError::DependencyPinned)
        );
        assert_unchanged();
        let pin = table
            .pin_authority(res, authority)
            .expect("non-retiring phase pin");
        assert!(pin.matches_authority_exact(res, authority));
        assert_eq!(pin.meta(), authority.meta);
        assert_eq!(table.owner_of(res), Some(OWNER_LOCKED));
        assert!(first.matches_authority_exact(res, authority));
        assert!(second.matches_authority_exact(res, authority));
        assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 2);
        assert!(table.release(res, owner).is_err());
        assert!(table.transfer(res, owner, owner + 1).is_err());
        assert!(table.rotate_meta(res, owner, 0x42, 8).is_err());
        assert!(table.begin_group_exit_reservation(&[owner]).is_err());
        assert_eq!(table.meta[index].load(Ordering::Acquire), original_meta);
        assert_eq!(
            table.incarnations[index].load(Ordering::Acquire),
            original_incarnation
        );
        drop(pin);
        assert_unchanged();
        drop(first);
        assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 1);
        assert_eq!(
            table.release(res, owner),
            Err(ResTableError::DependencyPinned)
        );
        drop(second);
        assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 0);
        table.release(res, owner).unwrap();
    }

    #[test]
    fn dependency_pin_rejects_wrong_and_stale_exact_authority() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0, 0x0A41_1002);
        let owner = 0xA421;
        let claim = TABLE
            .claim_with_publication_custody(res, owner)
            .expect("first incarnation");
        let first = claim
            .newly_acquired_authority_exact(res, owner)
            .expect("first authority");
        claim.complete_capability_publication();

        let wrong_owner = ResAuthoritySnapshotV1 {
            meta: ResMeta {
                owner: owner + 1,
                ..first.meta
            },
            incarnation: first.incarnation,
        };
        assert_eq!(
            TABLE.pin_dependency_authority(res, wrong_owner).err(),
            Some(ResTableError::OwnerMismatch)
        );
        let wrong_incarnation = ResAuthoritySnapshotV1 {
            incarnation: first.incarnation + 1,
            ..first
        };
        assert_eq!(
            TABLE.pin_dependency_authority(res, wrong_incarnation).err(),
            Some(ResTableError::Race)
        );

        let pin = TABLE
            .pin_dependency_authority(res, first)
            .expect("exact dependency pin");
        assert!(pin.matches_authority_exact(res, first));
        drop(pin);
        TABLE
            .release(res, owner)
            .expect("release first incarnation");
        let claim = TABLE
            .claim_with_publication_custody(res, owner)
            .expect("second incarnation");
        let second = claim
            .newly_acquired_authority_exact(res, owner)
            .expect("second authority");
        assert_ne!(first.incarnation, second.incarnation);
        claim.complete_capability_publication();
        assert_eq!(
            TABLE.pin_dependency_authority(res, first).err(),
            Some(ResTableError::Race)
        );
        TABLE.release(res, owner).expect("test cleanup");
    }

    #[test]
    fn terminal_reclaim_context_requires_exact_table_epoch_and_locked_inventory() {
        let table = ResTable::<16>::new();
        let other = ResTable::<16>::new();
        let resource = ResId::make(0, 0x00af_3100);
        let owner = 0x4756;
        table.claim(resource, owner).unwrap();
        other.claim(resource, owner).unwrap();
        let reservation = match table.begin_group_exit_reservation(&[owner]).unwrap() {
            ResGroupExitReservationBegin::Owner(reservation) => reservation,
            ResGroupExitReservationBegin::Replay(_) => panic!("fresh terminal cannot replay"),
        };
        let other_reservation = match other.begin_group_exit_reservation(&[owner]).unwrap() {
            ResGroupExitReservationBegin::Owner(reservation) => reservation,
            ResGroupExitReservationBegin::Replay(_) => panic!("fresh terminal cannot replay"),
        };
        assert_eq!(reservation.epoch(), other_reservation.epoch());
        let committed = reservation.commit_release_terminal_infallible();
        let epoch = committed.receipt.epoch;
        let valid = committed.matches_reclaim_context(&table, epoch);
        let wrong_table = committed.matches_reclaim_context(&other, epoch);
        let wrong_epoch = committed.matches_reclaim_context(&table, epoch + 1);
        let zero_epoch = committed.matches_reclaim_context(&table, 0);
        let first = committed.resources.as_ref().unwrap()[0];
        table.dependency_pins[first.idx].store(1, Ordering::Release);
        let wrong_inventory = committed.matches_reclaim_context(&table, epoch);
        table.dependency_pins[first.idx].store(0, Ordering::Release);
        let premature = table.claim_with_publication_custody(resource, owner + 1);
        let reused_before_cleanup = premature.is_ok();
        drop(premature);
        committed.complete_after_cleanup();
        drop(other_reservation);
        assert!(valid);
        assert!(!wrong_table && !wrong_epoch && !zero_epoch && !wrong_inventory);
        assert!(!reused_before_cleanup);
    }

    #[test]
    fn terminal_resource_reuse_rejects_changed_release_inventory_before_publishing_any_slot() {
        for fault in 0..4 {
            let table = ResTable::<16>::new();
            let resources = [ResId::make(0, 0x00af_4000), ResId::make(0, 0x00af_4001)];
            let owner = 0x4755;
            for res in resources {
                table.claim(res, owner).unwrap();
            }
            let reservation = match table.begin_group_exit_reservation(&[owner]).unwrap() {
                ResGroupExitReservationBegin::Owner(reservation) => reservation,
                ResGroupExitReservationBegin::Replay(_) => panic!("fresh terminal cannot replay"),
            };
            let committed = reservation.commit_release_terminal_infallible();
            let journal = committed.resources.as_ref().unwrap();
            let first = journal[0];
            let last = journal[1];
            match fault {
                0 => table.incarnations[last.idx].store(last.incarnation + 1, Ordering::Release),
                1 => table.meta[last.idx].store(last.original_meta, Ordering::Release),
                2 => table.dependency_pins[last.idx].store(1, Ordering::Release),
                3 => table.slots[last.idx].store(
                    ResTable::<16>::encode_slot(resources[1], owner + 1),
                    Ordering::Release,
                ),
                _ => unreachable!(),
            }
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    committed.complete_after_cleanup();
                }))
                .is_err()
            );
            assert_eq!(
                table.slots[first.idx].load(Ordering::Acquire),
                ResTable::<16>::encode_slot(resources[0], OWNER_LOCKED)
            );
            assert!(
                table
                    .claim_existing_with_publication_custody(resources[0], owner + 1)
                    .is_err()
            );
        }
    }

    #[test]
    fn ram_backing_mutation_transfers_pin_and_keeps_release_hidden_until_consumer_finishes() {
        let table = ResTable::<16>::new();
        let resource = ResId::make(0, 0x00af_1000);
        let owner = 0x4750;
        let successor = 0x4751;
        let claim = table
            .claim_with_publication_custody(resource, owner)
            .unwrap();
        let authority = claim
            .newly_acquired_authority_exact(resource, owner)
            .unwrap();
        let mut pin = claim.complete_publication_with_dependency_pin();
        let index = pin.idx;
        let transfer = pin
            .reserve_ram_backing_mutation_exact(resource, authority, Some(successor))
            .unwrap();
        assert_eq!(table.owner_of(resource), Some(OWNER_LOCKED));
        assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 1);
        assert!(transfer.matches_transfer_exact(resource, authority, successor));
        drop(transfer);
        assert_eq!(table.authority_snapshot_of(resource), Some(authority));
        assert!(pin.matches_authority_exact(resource, authority));
        let committed = pin
            .reserve_ram_backing_mutation_exact(resource, authority, Some(successor))
            .unwrap()
            .commit_transfer();
        let next = ResAuthoritySnapshotV1 {
            meta: ResMeta {
                owner: successor,
                ..authority.meta
            },
            ..authority
        };
        assert_eq!(table.authority_snapshot_of(resource), Some(next));
        assert!(pin.matches_authority_exact(resource, next));
        assert!(
            table
                .begin_group_exit_reservation(&[owner, successor])
                .is_err()
        );
        drop(committed);
        // The retained backing pin blocks all ordinary mutations, including
        // group exit with an omitted backing inventory.
        assert_eq!(
            table.reserve_authority(resource, next).err(),
            Some(ResTableError::DependencyPinned)
        );
        assert!(table.begin_group_exit_reservation(&[successor]).is_err());
        let release = pin
            .reserve_ram_backing_mutation_exact(resource, next, None)
            .unwrap()
            .commit_release_with_custody();
        assert!(!pin.active);
        assert_eq!(table.owner_of(resource), Some(OWNER_LOCKED));
        assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 0);
        assert!(
            table
                .claim_with_publication_custody(resource, successor)
                .is_err()
        );
        assert!(table.begin_group_exit_reservation(&[successor]).is_err());
        // The actual consumer must remove its CapSlot and return its exact
        // allocator identity before relinquishing this post-release custody.
        drop(release);
        assert_eq!(table.owner_of(resource), Some(0));
        drop(pin);
        let replacement = table
            .claim_with_publication_custody(resource, successor)
            .unwrap();
        assert_ne!(
            replacement
                .newly_acquired_authority_exact(resource, successor)
                .unwrap()
                .incarnation,
            authority.incarnation
        );
    }

    #[test]
    fn ram_backing_mutation_rejects_extra_dependencies_and_wrong_identity_without_unpinning() {
        let table = ResTable::<16>::new();
        let resource = ResId::make(0, 0x00af_2000);
        let owner = 0x4752;
        let claim = table
            .claim_with_publication_custody(resource, owner)
            .unwrap();
        let authority = claim
            .newly_acquired_authority_exact(resource, owner)
            .unwrap();
        let mut pin = claim.complete_publication_with_dependency_pin();
        let index = pin.idx;
        let extra = table.pin_dependency_authority(resource, authority).unwrap();
        for successor in [None, Some(owner + 1)] {
            assert_eq!(
                pin.reserve_ram_backing_mutation_exact(resource, authority, successor)
                    .err(),
                Some(ResTableError::DependencyPinned)
            );
            assert_eq!(table.authority_snapshot_of(resource), Some(authority));
            assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 2);
        }
        drop(extra);
        let wrong_owner = ResAuthoritySnapshotV1 {
            meta: ResMeta {
                owner: owner + 1,
                ..authority.meta
            },
            ..authority
        };
        let stale = ResAuthoritySnapshotV1 {
            incarnation: authority.incarnation + 1,
            ..authority
        };
        let wrong_generation = ResAuthoritySnapshotV1 {
            meta: ResMeta {
                generation: authority.meta.generation + 1,
                ..authority.meta
            },
            ..authority
        };
        for (res, expected, successor) in [
            (resource, authority, Some(0)),
            (resource, authority, Some(OWNER_LOCKED)),
            (ResId::make(0, 0x00af_2001), authority, None),
            (resource, wrong_owner, None),
            (resource, stale, None),
            (resource, wrong_generation, None),
        ] {
            assert!(
                pin.reserve_ram_backing_mutation_exact(res, expected, successor)
                    .is_err()
            );
            assert_eq!(table.authority_snapshot_of(resource), Some(authority));
            assert_eq!(table.dependency_pins[index].load(Ordering::Acquire), 1);
        }
        let control = ResId::make(6, 0x00af_2002);
        let claim = table
            .claim_with_publication_custody(control, owner)
            .unwrap();
        let control_authority = claim
            .newly_acquired_authority_exact(control, owner)
            .unwrap();
        let mut control_pin = claim.complete_publication_with_dependency_pin();
        assert!(
            control_pin
                .reserve_ram_backing_mutation_exact(control, control_authority, None)
                .is_err()
        );
        assert!(control_pin.matches_authority_exact(control, control_authority));
        drop(control_pin);
        table.release(control, owner).unwrap();
        drop(pin);
        table.release(resource, owner).unwrap();
    }

    #[test]
    fn group_exit_release_rejects_a_terminal_dependency_count_above_zero() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0, 0x0A41_1004);
        let owner = 0xA441;
        let claim = TABLE
            .claim_with_publication_custody(res, owner)
            .expect("fresh mapped resource");
        let authority = claim
            .newly_acquired_authority_exact(res, owner)
            .expect("exact mapped authority");
        let pin = claim.complete_publication_with_dependency_pin();
        let dependency = ResGroupExitDependencyWitnessV1 {
            res,
            authority,
            armed_count: 1,
            terminal_count: 1,
        };
        let outcome = TABLE.begin_group_exit_reservation_for_root_members_with_dependencies(
            &[owner],
            &[owner],
            &[],
            &[dependency],
        );
        assert!(matches!(
            outcome,
            Err(ResGroupExitReservationError::DependencyPinned)
        ));
        assert_eq!(TABLE.owner_of(res), Some(owner));
        drop(pin);
        TABLE.release(res, owner).expect("test cleanup");
    }

    #[test]
    fn exhausted_generation_retires_tombstone_instead_of_wrapping() {
        static TABLE: ResTable<1> = ResTable::new();
        let res = ResId::make(0xA, 15);
        TABLE.claim(res, 1).expect("claim");
        TABLE.meta[0].store(
            ResTable::<1>::encode_meta(u16::MAX - 1, 7, 99),
            Ordering::Release,
        );

        TABLE.release(res, 1).expect("last releasable generation");
        let retired = TABLE.meta_of(res).expect("retired tombstone");
        assert_eq!(retired.owner, 0);
        assert_eq!(retired.generation, 0);
        assert!(TABLE.row_is_spent(res));
        assert!(!TABLE.row_is_spent(ResId::make(0xA, 16)));
        assert_eq!(TABLE.claim(res, 2), Err(ClaimError::TableFull));
        assert_eq!(
            TABLE.claim(ResId::make(0xA, 16), 2),
            Err(ClaimError::TableFull)
        );
    }

    #[test]
    fn committed_release_keeps_group_exit_fenced_until_capability_removal() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0x1711;
        let res = ResId::make(0xA, 0x171);
        TABLE.claim(res, owner).expect("claim release resource");
        let authority = TABLE.authority_snapshot_of(res).expect("release authority");
        let guard = TABLE
            .reserve_authority(res, authority)
            .expect("exact release guard");
        let custody = guard.commit_release_with_custody();
        assert_eq!(TABLE.owner_of(res), Some(OWNER_LOCKED));
        assert_eq!(
            TABLE.claim(res, owner),
            Err(ClaimError::Conflict(OWNER_LOCKED))
        );
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::Busy | ResGroupExitReservationError::Race)
        ));

        drop(custody);
        assert_eq!(TABLE.owner_of(res), Some(0));
        let reservation = match TABLE
            .begin_group_exit_reservation(&[owner])
            .expect("fence opens after coupled capability removal")
        {
            ResGroupExitReservationBegin::Owner(reservation) => reservation,
            ResGroupExitReservationBegin::Replay(_) => panic!("unexpected replay"),
        };
        reservation.abort();
    }

    #[test]
    fn exact_owner_read_pin_rejects_every_identity_drift_without_mutation() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0xA, 13);
        let owner = 0x1301;
        TABLE.claim(res, owner).expect("claim exact pin resource");
        let expected = TABLE
            .rotate_meta(res, owner, 0x42, 0x1234)
            .expect("install exact metadata");
        let index = ResTable::<16>::probe_start(res);
        let original_slot = TABLE.slots[index].load(Ordering::Acquire);
        let original_meta = TABLE.meta[index].load(Ordering::Acquire);
        let assert_unchanged = || {
            assert_eq!(TABLE.slots[index].load(Ordering::Acquire), original_slot);
            assert_eq!(TABLE.meta[index].load(Ordering::Acquire), original_meta);
            assert_eq!(TABLE.active_owner_operations.load(Ordering::Acquire), 0);
        };

        assert!(matches!(
            TABLE.pin_exact_meta(ResId::make(0xA, 14), expected),
            Err(ResTableError::NotFound)
        ));
        assert_unchanged();

        let wrong_owner = ResMeta {
            owner: owner + 1,
            ..expected
        };
        assert!(matches!(
            TABLE.pin_exact_meta(res, wrong_owner),
            Err(ResTableError::OwnerMismatch)
        ));
        assert_unchanged();

        let wrong_generation = ResMeta {
            generation: expected.generation + 1,
            ..expected
        };
        assert!(matches!(
            TABLE.pin_exact_meta(res, wrong_generation),
            Err(ResTableError::Race)
        ));
        assert_unchanged();

        let wrong_key = ResMeta {
            key_id: expected.key_id.wrapping_add(1),
            ..expected
        };
        assert!(matches!(
            TABLE.pin_exact_meta(res, wrong_key),
            Err(ResTableError::Race)
        ));
        assert_unchanged();

        let wrong_expiry = ResMeta {
            expiry: expected.expiry.wrapping_add(1),
            ..expected
        };
        assert!(matches!(
            TABLE.pin_exact_meta(res, wrong_expiry),
            Err(ResTableError::Race)
        ));
        assert_unchanged();

        assert!(matches!(
            TABLE.pin_exact_meta(
                res,
                ResMeta {
                    owner: 0,
                    ..expected
                }
            ),
            Err(ResTableError::OwnerMismatch)
        ));
        assert_unchanged();
    }

    #[test]
    fn exact_owner_read_pin_blocks_duplicate_writers_and_group_exit() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0xA, 15);
        let owner = 0x1401;
        let successor = 0x1402;
        TABLE.claim(res, owner).expect("claim exact pin resource");
        let expected = TABLE
            .rotate_meta(res, owner, 0x43, 0x2234)
            .expect("install exact metadata");
        let pin = TABLE
            .pin_exact_meta(res, expected)
            .expect("pin exact resource identity");

        assert!(matches!(
            TABLE.pin_exact_meta(res, expected),
            Err(ResTableError::Locked)
        ));
        assert_eq!(TABLE.release(res, owner), Err(ResTableError::Locked));
        assert_eq!(
            TABLE.rotate_meta(res, owner, 0x44, 0x3234),
            Err(ResTableError::Locked)
        );
        assert_eq!(
            TABLE.transfer(res, owner, successor),
            Err(ResTableError::Locked)
        );
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::Race)
        ));
        assert_eq!(
            TABLE.group_exit_state.load(Ordering::Acquire),
            GROUP_EXIT_IDLE
        );
        assert_eq!(pin.meta(), expected);

        drop(pin);
        assert_eq!(TABLE.meta_of(res), Some(expected));
        let reservation = expect_owner(TABLE.begin_group_exit_reservation(&[owner]));
        reservation.abort();
    }

    #[test]
    fn exact_owner_read_pin_slot_corruption_fail_stops_without_overwrite() {
        let table: ResTable<4> = ResTable::new();
        let res = ResId::make(0xA, 16);
        let owner = 0x1501;
        let corrupted_owner = 0x1502;
        table.claim(res, owner).expect("claim exact pin resource");
        let expected = table.meta_of(res).expect("exact metadata");
        let index = ResTable::<4>::probe_start(res);
        let pin = table
            .pin_exact_meta(res, expected)
            .expect("pin exact resource identity");
        let corrupted_slot = ResTable::<4>::encode_slot(res, corrupted_owner);
        table.slots[index].store(corrupted_slot, Ordering::Release);

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(pin)));
        assert!(outcome.is_err());
        assert_eq!(table.slots[index].load(Ordering::Acquire), corrupted_slot);
        assert_eq!(
            table.meta_of(res).expect("corrupted slot").owner,
            corrupted_owner
        );
        assert_eq!(table.active_owner_operations.load(Ordering::Acquire), 0);
    }

    #[test]
    fn reclaim_reuses_capacity_but_never_authentication_incarnation() {
        static TABLE: ResTable<1> = ResTable::new();
        let original = ResId::make(0xA, 1);
        let colliding = ResId::make(0xA, 2);
        TABLE.claim(original, 1).expect("original claim");
        let first = TABLE
            .authority_snapshot_of(original)
            .expect("original authority");
        let secret = [0x5au8; 32];
        let rights = crate::cap::Rights::T.bits();
        let stale_mac = crate::cap::auth_core::sign_capability_v3(
            &secret,
            original.0,
            rights,
            first.meta.generation,
            first.meta.key_id,
            first.meta.expiry,
            first.incarnation,
        );
        TABLE.release(original, 1).expect("old release");
        TABLE.claim(colliding, 2).expect("foreign reuses tombstone");
        let foreign = TABLE
            .authority_snapshot_of(colliding)
            .expect("foreign authority");
        assert_ne!(foreign.incarnation, first.incarnation);
        TABLE.release(colliding, 2).expect("colliding cleanup");
        TABLE.claim(original, 1).expect("original reuses capacity");
        let second = TABLE
            .authority_snapshot_of(original)
            .expect("second original authority");

        // The bounded generation can legitimately restart after another
        // ResId consumed the slot; the noncycling incarnation is the ABA
        // authority and therefore must never repeat.
        assert_eq!(first.meta.generation, second.meta.generation);
        assert_ne!(first.incarnation, second.incarnation);
        assert_ne!(foreign.incarnation, second.incarnation);
        assert_eq!(second.meta.key_id, 0);
        assert_eq!(second.meta.expiry, 0);
        assert!(matches!(
            TABLE.reserve_authority(original, first),
            Err(ResTableError::Race)
        ));
        assert_eq!(TABLE.owner_of(original), Some(1));
        assert!(!crate::cap::auth_core::verify_capability_v3(
            &secret,
            original.0,
            rights,
            second.meta.generation,
            second.meta.key_id,
            second.meta.expiry,
            second.incarnation,
            stale_mac,
        ));
    }

    #[test]
    fn allocation_incarnation_exhaustion_is_fail_closed_without_slot_loss() {
        static TABLE: ResTable<1> = ResTable::new();
        let res = ResId::make(0xA, 0x44);
        TABLE.next_incarnation.store(u64::MAX, Ordering::Release);

        assert_eq!(TABLE.claim(res, 1), Err(ClaimError::TableFull));
        assert_eq!(TABLE.slots[0].load(Ordering::Acquire), 0);
        assert_eq!(TABLE.incarnations[0].load(Ordering::Acquire), 0);
    }

    #[test]
    fn hardware_origin_cannot_be_inferred_from_owner_zero_or_promoted_from_dynamic_identity() {
        for initial_owner in [0, 0x4757] {
            let table = ResTable::<8>::new();
            let resource = ResId::make(0, 0x00af_6000);
            table.claim(resource, initial_owner).unwrap();
            if initial_owner != 0 {
                table.release(resource, initial_owner).unwrap();
            }
            let before = stored_slot_state_for_test(&table, resource);
            assert!(table.register_unowned_hardware_identity(resource).is_err());
            assert_eq!(
                table
                    .claim_existing_with_publication_custody(resource, 0x4758)
                    .err(),
                Some(ClaimExistingErrorV1::NotFound)
            );
            assert_eq!(stored_slot_state_for_test(&table, resource), before);
        }
        let table = ResTable::<8>::new();
        for resource in [
            ResId(0),
            ResId::make(4, 1),
            ResId::make(0xA, 1),
            ResId::make(0xF, 1),
        ] {
            assert!(table.register_unowned_hardware_identity(resource).is_err());
            assert!(
                table
                    .claim_existing_with_publication_custody(resource, 0x4758)
                    .is_err()
            );
        }
        assert!(
            table
                .slots
                .iter()
                .all(|slot| slot.load(Ordering::Acquire) == 0)
        );
    }

    #[test]
    fn registered_hardware_inventory_survives_collisions_abort_release_and_capacity_pressure() {
        let table = ResTable::<2>::new();
        let resource = ResId::make(0, 0x00af_7000);
        let other = ResId::make(0, 0x00af_7002);
        let owner = 0x4759;
        table.register_unowned_hardware_identity(resource).unwrap();
        let registered = stored_slot_state_for_test(&table, resource);
        table.register_unowned_hardware_identity(resource).unwrap();
        assert_eq!(stored_slot_state_for_test(&table, resource), registered);
        // A device that was never registered is refused, past the collision too.
        for absent in [other, ResId::make(0, 0x00af_7001)] {
            assert!(
                table
                    .claim_existing_with_publication_custody(absent, owner)
                    .is_err()
            );
            assert_eq!(table.authority_snapshot_of(absent), None);
        }
        assert!(
            table
                .claim_with_publication_custody(resource, owner)
                .is_err()
        );
        // A free hardware identity is a retained inventory root, not a reusable
        // colliding tombstone. A second registration must preserve the first.
        table.register_unowned_hardware_identity(other).unwrap();
        assert_eq!(stored_slot_state_for_test(&table, resource), registered);
        assert_eq!(
            table.claim(ResId::make(0, 0x00af_7004), owner),
            Err(ClaimError::TableFull)
        );
        let aborted = table
            .claim_existing_with_publication_custody(resource, owner)
            .unwrap();
        drop(aborted);
        let acquired = table
            .claim_existing_with_publication_custody(resource, owner)
            .unwrap();
        acquired.complete_capability_publication();
        let before_release = table.authority_snapshot_of(resource).unwrap();
        table.release(resource, owner).unwrap();
        let next = table
            .claim_existing_with_publication_custody(resource, owner + 1)
            .unwrap();
        let next_authority = next
            .newly_acquired_authority_exact(resource, owner + 1)
            .unwrap();
        assert_ne!(next_authority.incarnation, before_release.incarnation);
        assert!(next_authority.meta.generation > before_release.meta.generation);
        assert!(table.claim_with_publication_custody(other, owner).is_err());
    }

    #[test]
    fn fresh_allocator_group_rejects_registered_hardware_without_leaking_earlier_claims() {
        let table = ResTable::<8>::new();
        let base = ResId::make(0, 0x00af_8000);
        let hardware = ResId::make(0, base.payload() + 1);
        let owner = 0x475a;
        table.register_unowned_hardware_identity(hardware).unwrap();
        let before = stored_slot_state_for_test(&table, hardware);
        assert!(
            table
                .claim_fresh_contiguous_group_dependency_authority(base, 2, owner)
                .is_err()
        );
        assert_eq!(stored_slot_state_for_test(&table, hardware), before);
        assert_eq!(table.authority_snapshot_of(base), None);
        assert!(
            table
                .dependency_pins
                .iter()
                .all(|pin| pin.load(Ordering::Acquire) == 0)
        );
        assert_eq!(
            table
                .claim_existing_with_publication_custody(base, owner)
                .err(),
            Some(ClaimExistingErrorV1::NotFound)
        );
        drop(
            table
                .claim_existing_with_publication_custody(hardware, owner)
                .unwrap(),
        );
    }

    #[test]
    fn existing_only_claim_acquires_registered_hardware_and_is_same_owner_idempotent() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0x4e01;
        let resources = [
            ResId::make(0, 0x101),
            ResId::make(1, 0x102),
            ResId::make(2, 0x103),
            ResId::make(3, 0x104),
        ];

        for res in resources {
            TABLE
                .register_unowned_hardware_identity(res)
                .expect("typed inventory registration");
            let (registered, registered_incarnation) =
                stored_slot_state_for_test(&TABLE, res).expect("registered owner-zero identity");
            assert_eq!(registered.owner, 0);
            assert_ne!(registered_incarnation, 0);
            assert_eq!(TABLE.authority_snapshot_of(res), None);

            let acquired = TABLE
                .claim_existing_with_publication_custody(res, owner)
                .expect("existing hardware identity is acquirable");
            assert_eq!(acquired.disposition(), ClaimDispositionV1::NewlyAcquired);
            acquired.complete_capability_publication();
            let owned = TABLE
                .authority_snapshot_of(res)
                .expect("published hardware authority");
            assert_eq!(owned.meta.owner, owner);
            assert_ne!(owned.incarnation, registered_incarnation);

            let idempotent = TABLE
                .claim_existing_with_publication_custody(res, owner)
                .expect("same owner exact refresh");
            assert_eq!(
                idempotent.disposition(),
                ClaimDispositionV1::AlreadyOwnedByCaller
            );
            idempotent.complete_capability_publication();
            assert_eq!(TABLE.authority_snapshot_of(res), Some(owned));

            TABLE.release(res, owner).expect("hardware test cleanup");
        }
    }

    #[test]
    fn pinned_rotation_guard_rejects_hidden_and_wrong_tuples_and_restores_precommit() {
        let table = ResTable::<16>::new();
        let res = ResId::make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, 0x1a1);
        let publication = table.claim_with_publication_custody(res, 0x1a1).unwrap();
        let original = publication
            .newly_acquired_authority_exact(res, 0x1a1)
            .unwrap();
        let mut claim = publication
            .complete_hidden_publication_exact(res, 0x1a1, original)
            .unwrap_or_else(|_| panic!("hidden claim"));
        assert!(matches!(
            claim.begin_visible_rotation_exact(original),
            Err(ResTableError::Race)
        ));
        // Private edge seeding only. The production phase transition is tested
        // through real selector/admission/permit in unpublished_generation_v2_tests.
        claim.phase = ResHiddenPublishedClaimPhaseV1::VisibleRetained;
        for field in 0..5 {
            let mut wrong = original;
            match field {
                0 => wrong.meta.owner += 1,
                1 => wrong.meta.generation += 1,
                2 => wrong.meta.key_id += 1,
                3 => wrong.meta.expiry += 1,
                _ => wrong.incarnation += 1,
            }
            assert!(matches!(
                claim.begin_visible_rotation_exact(wrong),
                Err(ResTableError::Race)
            ));
            assert_eq!(table.authority_snapshot_of(res), Some(original));
        }
        let before = stored_slot_state_for_test(&table, res);
        let guard = claim.begin_visible_rotation_exact(original).unwrap();
        assert!(table.authority_snapshot_of(res).is_none());
        assert!(table.begin_group_exit_reservation(&[0x1a1]).is_err());
        drop(guard);
        assert_eq!(stored_slot_state_for_test(&table, res), before);
        assert!(claim.retained_custody_is_exact());
        // Return this private seeded fixture to its actual hidden phase.
        claim.phase = ResHiddenPublishedClaimPhaseV1::HiddenResident;
        claim.rollback_hidden_publication_infallible();
    }

    #[test]
    fn pinned_rotation_exhaustion_disarms_exact_claim_before_publishing_tombstone() {
        let table = ResTable::<16>::new();
        let res = ResId::make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, 0x1a2);
        let publication = table.claim_with_publication_custody(res, 0x1a2).unwrap();
        let original = publication
            .newly_acquired_authority_exact(res, 0x1a2)
            .unwrap();
        let mut claim = publication
            .complete_hidden_publication_exact(res, 0x1a2, original)
            .unwrap_or_else(|_| panic!("hidden claim"));
        // Fault/edge seed, not a second production admission constructor.
        claim.phase = ResHiddenPublishedClaimPhaseV1::VisibleRetained;
        claim.authority.meta.generation = u16::MAX - 1;
        claim.authority.meta.key_id = 7;
        claim.authority.meta.expiry = 0xffff_fffe;
        let last = claim.authority();
        let dependency = claim.dependency.as_mut().unwrap();
        let idx = dependency.idx;
        let raw =
            ResTable::<16>::encode_meta(last.meta.generation, last.meta.key_id, last.meta.expiry);
        dependency.raw_meta = raw;
        table.meta[idx].store(raw, Ordering::Release);
        let outcome = claim.begin_visible_rotation_exact(last).unwrap().commit();
        let ResPinnedRotationOutcomeV1::RetiredExhausted(authority, publication) = outcome else {
            panic!("must not wrap");
        };
        assert_eq!(
            authority.meta,
            ResMeta {
                owner: 0,
                generation: 0,
                key_id: 7,
                expiry: 0xffff_fffe
            }
        );
        assert_eq!(authority.incarnation, last.incarnation);
        assert!(!claim.armed);
        assert!(claim.dependency.is_none());
        assert_eq!(table.dependency_pins[idx].load(Ordering::Acquire), 0);
        assert_eq!(table.owner_of(res), Some(OWNER_LOCKED));
        assert!(table.begin_group_exit_reservation(&[0x1a2]).is_err());
        assert!(table.claim_with_publication_custody(res, 0x1a2).is_err());
        drop(claim);
        publication.finish_infallible();
        assert_eq!(table.owner_of(res), Some(0));
        assert!(table.claim_with_publication_custody(res, 0x1a2).is_err());
        assert_eq!(
            table.meta[idx].load(Ordering::Acquire),
            ResTable::<16>::encode_meta(0, 7, 0xffff_fffe)
        );
    }

    #[test]
    fn same_owner_claim_cannot_mint_hidden_publication_custody() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0, 0x0A41_2002);
        let owner = 0xA423;
        TABLE.claim(res, owner).expect("seed existing owner");
        let authority = TABLE
            .authority_snapshot_of(res)
            .expect("existing exact authority");
        let existing = TABLE
            .claim_with_publication_custody(res, owner)
            .expect("same-owner publication custody");
        assert_eq!(
            existing.disposition(),
            ClaimDispositionV1::AlreadyOwnedByCaller
        );
        let existing = match existing.complete_hidden_publication_exact(res, owner, authority) {
            Ok(hidden) => {
                core::mem::forget(hidden);
                panic!("same-owner claim minted fresh hidden authority")
            }
            Err(existing) => existing,
        };
        existing.complete_capability_publication();
        assert_eq!(TABLE.authority_snapshot_of(res), Some(authority));
        TABLE.release(res, owner).expect("cleanup existing owner");
    }

    #[test]
    fn foreign_claim_is_non_destructive() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(0xA, 0x32);
        let owner = 0x4201;
        let foreign = 0x4202;
        TABLE.claim(res, owner).expect("owner claim");
        TABLE
            .rotate_meta(res, owner, 7, 91)
            .expect("install recognizable owner metadata");
        let before = TABLE.meta_of(res).expect("owner metadata");

        assert_eq!(
            TABLE.claim_with_disposition(res, foreign),
            Err(ClaimError::Conflict(owner))
        );
        assert_eq!(TABLE.owner_of(res), Some(owner));
        assert_eq!(TABLE.meta_of(res), Some(before));
    }

    #[test]
    fn spawn_endpoint_rotation_rejects_old_generation_and_exhaustion_retires_sticky() {
        static TABLE: ResTable<8> = ResTable::new();
        let owner = 1;
        let endpoint = ResId::make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, owner);
        TABLE.claim(endpoint, owner).expect("endpoint claim");
        let first = TABLE.meta_of(endpoint).expect("first endpoint generation");
        let second = TABLE
            .reserve_generation(endpoint, owner, first.generation)
            .expect("reserve endpoint rotation")
            .commit_rotation_or_retire_exhausted(first.key_id, first.expiry)
            .expect("endpoint rotation");
        assert_ne!(second.generation, first.generation);
        assert!(
            matches!(
                TABLE.reserve_generation(endpoint, owner, first.generation),
                Err(ResTableError::Race)
            ),
            "an old endpoint lease must not cross a rebind"
        );

        let index = ResTable::<8>::probe_start(endpoint);
        TABLE.meta[index].store(
            ResTable::<8>::encode_meta(u16::MAX - 1, second.key_id, second.expiry),
            Ordering::Release,
        );
        assert_eq!(
            TABLE
                .reserve_generation(endpoint, owner, u16::MAX - 1)
                .expect("reserve exhausted endpoint")
                .commit_rotation_or_retire_exhausted(second.key_id, second.expiry),
            Err(ResTableError::GenerationExhausted)
        );
        let retired = TABLE.meta_of(endpoint).expect("retired endpoint tombstone");
        assert_eq!(retired.owner, 0);
        assert_eq!(retired.generation, 0);
        assert_eq!(TABLE.claim(endpoint, owner), Err(ClaimError::TableFull));
    }

    fn expect_owner<const N: usize>(
        result: Result<ResGroupExitReservationBegin<'_, N>, ResGroupExitReservationError>,
    ) -> ResGroupExitReservation<'_, N> {
        match result.expect("group-exit begin") {
            ResGroupExitReservationBegin::Owner(owner) => owner,
            ResGroupExitReservationBegin::Replay(_) => panic!("unexpected replay"),
        }
    }

    #[test]
    fn group_exit_reservation_commits_every_owned_resource() {
        static TABLE: ResTable<32> = ResTable::new();
        let owners = [0x1001, 0x1002];
        let resources = [
            ResId::make(1, 1),
            ResId::make(1, 2),
            ResId::make(1, 3),
            ResId::make(1, 4),
        ];
        TABLE.claim(resources[0], owners[0]).unwrap();
        TABLE.claim(resources[1], owners[1]).unwrap();
        TABLE.claim(resources[2], owners[0]).unwrap();
        TABLE.claim(resources[3], 0x2001).unwrap();
        let before = resources[..3]
            .iter()
            .map(|res| TABLE.meta_of(*res).unwrap().generation)
            .collect::<Vec<_>>();

        let reservation = expect_owner(TABLE.begin_group_exit_reservation(&owners));
        assert_eq!(reservation.resource_count(), 3);
        assert!(reservation.contains_release_for_owner(resources[0], owners[0]));
        assert!(reservation.contains_release_for_owner(resources[1], owners[1]));
        assert!(!reservation.contains_release_for_owner(resources[0], owners[1]));
        assert!(!reservation.contains_release_for_owner(resources[3], 0x2001));
        let committed = reservation.commit_release_for_reversible_release();
        assert_eq!(committed.released, 3);
        for (idx, res) in resources[..3].iter().enumerate() {
            assert_eq!(TABLE.owner_of(*res), Some(0));
            assert_ne!(TABLE.meta_of(*res).unwrap().generation, before[idx]);
        }
        assert_eq!(TABLE.owner_of(resources[3]), Some(0x2001));
    }

    #[test]
    fn group_exit_rejects_unreleasable_generation_without_leaking_fence() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0x8111;
        let res = ResId::make(7, 15);
        TABLE.claim(res, owner).expect("claim");
        let index = ResTable::<16>::probe_start(res);
        TABLE.meta[index].store(
            ResTable::<16>::encode_meta(u16::MAX, 5, 55),
            Ordering::Release,
        );
        let before = TABLE.meta_of(res).expect("before");

        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::GenerationExhausted)
        ));
        assert_eq!(TABLE.owner_of(res), Some(owner));
        assert_eq!(TABLE.meta_of(res), Some(before));
        assert_eq!(
            TABLE.group_exit_state.load(Ordering::Acquire),
            GROUP_EXIT_IDLE
        );
        assert!(TABLE.rotate_meta(res, owner, 6, 66).is_err());
    }

    #[test]
    fn group_exit_begin_observes_active_operation_and_fence_blocks_new_owner_ops() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0x3001;
        let res = ResId::make(2, 1);
        TABLE.claim(res, owner).unwrap();
        let active = TABLE.begin_owner_operation(&[owner]).unwrap();
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::Race)
        ));
        drop(active);

        let reservation = expect_owner(TABLE.begin_group_exit_reservation(&[owner]));
        assert_eq!(TABLE.release(res, owner), Err(ResTableError::Locked));
        assert_eq!(
            TABLE.rotate_meta(res, owner, 4, 5),
            Err(ResTableError::Locked)
        );
        assert_eq!(
            TABLE.claim(ResId::make(2, 2), owner),
            Err(ClaimError::Fenced)
        );
        assert_eq!(
            TABLE.release_owned_by_strict(owner),
            Err(ResTableError::Locked)
        );
        assert_eq!(
            TABLE.rotate_owned_by(owner, 6, 7),
            Err(ResTableError::Locked)
        );
        reservation.abort();
        assert_eq!(TABLE.owner_of(res), Some(owner));
    }

    #[test]
    fn group_exit_dense_journal_restores_exact_slots_after_partial_failure() {
        static TABLE: ResTable<64> = ResTable::new();
        let owner = 0x4001;
        let other = 0x5001;
        let resources = (1..=17)
            .map(|slot| ResId::make(3, slot))
            .collect::<Vec<_>>();
        let retained = ResId::make(3, 33);
        TABLE.claim(retained, other).unwrap();
        for &res in &resources {
            TABLE.claim(res, owner).unwrap();
        }
        let before = resources
            .iter()
            .map(|res| TABLE.meta_of(*res))
            .collect::<Vec<_>>();

        assert!(matches!(
            TABLE.begin_group_exit_reservation_inner(&[owner], Some(16)),
            Err(ResGroupExitReservationError::Race)
        ));
        for (&res, meta) in resources.iter().zip(before) {
            assert_eq!(TABLE.owner_of(res), Some(owner));
            assert_eq!(TABLE.meta_of(res), meta);
        }
        let reservation = expect_owner(TABLE.begin_group_exit_reservation(&[owner]));
        assert_eq!(reservation.resource_count(), resources.len());
        assert_eq!(
            reservation.commit_release_for_reversible_release().released,
            17
        );
        assert!(resources.iter().all(|res| TABLE.owner_of(*res) == Some(0)));
        assert_eq!(TABLE.owner_of(retained), Some(other));
    }

    #[test]
    fn group_exit_replay_is_observer_only_and_conflicting_batch_is_busy() {
        static TABLE: ResTable<16> = ResTable::new();
        let owners = [0x7001, 0x7002];
        let reservation = expect_owner(TABLE.begin_group_exit_reservation(&owners));
        let replay = match TABLE
            .begin_group_exit_reservation(&owners)
            .expect("exact replay")
        {
            ResGroupExitReservationBegin::Replay(replay) => replay,
            ResGroupExitReservationBegin::Owner(_) => panic!("replay acquired ownership"),
        };
        assert_eq!(replay.epoch(), reservation.epoch());
        assert_eq!(replay.owner_count(), owners.len());
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[0x8001]),
            Err(ResGroupExitReservationError::Busy)
        ));
        reservation.abort();
    }

    fn retain_witness<const N: usize>(
        table: &ResTable<N>,
        res: ResId,
    ) -> ResGroupExitResourceWitness {
        let meta = table.meta_of(res).expect("retained resource meta");
        ResGroupExitResourceWitness {
            res,
            owner: meta.owner,
            generation: meta.generation,
            action: ResGroupExitTerminalAction::RetainLocked,
        }
    }

    #[test]
    fn root_member_group_exit_rejects_noncanonical_or_non_subset_members() {
        static TABLE: ResTable<16> = ResTable::new();
        let root = [0xb101, 0xb102, 0xb103];

        for result in [
            TABLE.begin_group_exit_reservation_for_root_members(&[], &[root[0]], &[]),
            TABLE.begin_group_exit_reservation_for_root_members(
                &[root[1], root[0], root[2]],
                &[root[0]],
                &[],
            ),
            TABLE.begin_group_exit_reservation_for_root_members(&root, &[], &[]),
            TABLE.begin_group_exit_reservation_for_root_members(&root, &[root[1], root[0]], &[]),
            TABLE.begin_group_exit_reservation_for_root_members(&root, &[0xb104], &[]),
        ] {
            assert!(matches!(
                result,
                Err(ResGroupExitReservationError::InvalidOwnerSet)
            ));
        }
        assert_eq!(
            TABLE.group_exit_state.load(Ordering::Acquire),
            GROUP_EXIT_IDLE
        );
        assert_eq!(TABLE.group_exit_owner_count.load(Ordering::Acquire), 0);
    }

    #[test]
    fn root_member_group_exit_accepts_exact_survivor_retain_without_duplicate_journal() {
        static TABLE: ResTable<16> = ResTable::new();
        let root = [0xb701, 0xb702];
        let retired = ResId::make(1, 1);
        let survivor = ResId::make(1, 2);
        TABLE.claim(retired, root[0]).expect("retired claim");
        TABLE.claim(survivor, root[1]).expect("survivor claim");
        TABLE
            .rotate_meta(survivor, root[1], 37, 307)
            .expect("survivor metadata");
        let survivor_before = TABLE.meta_of(survivor).expect("survivor before");
        let survivor_retain = retain_witness(&TABLE, survivor);
        let retiring_retain = retain_witness(&TABLE, retired);
        let mut stale_survivor_retain = survivor_retain;
        stale_survivor_retain.generation = stale_survivor_retain.generation.saturating_add(1);

        assert!(matches!(
            TABLE.begin_group_exit_reservation_for_root_members(
                &root,
                &[root[0]],
                &[retiring_retain],
            ),
            Err(ResGroupExitReservationError::InvalidWitnessSet)
        ));
        assert!(matches!(
            TABLE.begin_group_exit_reservation_for_root_members(
                &root,
                &[root[0]],
                &[stale_survivor_retain],
            ),
            Err(ResGroupExitReservationError::Race)
        ));
        assert_eq!(TABLE.owner_of(survivor), Some(root[1]));
        assert_eq!(TABLE.meta_of(survivor), Some(survivor_before));
        let reservation = expect_owner(TABLE.begin_group_exit_reservation_for_root_members(
            &root,
            &[root[0]],
            &[survivor_retain],
        ));
        assert_eq!(reservation.resource_count(), 2);
        assert_eq!(reservation.release_count(), 1);
        assert_eq!(reservation.retained_count(), 1);
        assert!(reservation.contains_required_witnesses(&[survivor_retain]));

        let committed = reservation.commit_release_for_reversible_release();
        assert_eq!(committed.released, 1);
        assert_eq!(committed.retained, 1);
        assert_eq!(TABLE.owner_of(retired), Some(0));
        assert_eq!(TABLE.owner_of(survivor), Some(root[1]));
        assert_eq!(TABLE.meta_of(survivor), Some(survivor_before));
    }

    #[test]
    fn group_exit_mixed_terminal_journal_releases_owner_and_restores_retained_exactly() {
        static TABLE: ResTable<32> = ResTable::new();
        let owner = 0x9101;
        let released = ResId::make(0x06, 1);
        let retained = ResId::make(0x06, 2);
        TABLE.claim(released, owner).expect("release claim");
        TABLE.claim(retained, 0).expect("retained owner-zero claim");
        TABLE
            .rotate_meta(retained, 0, 17, 91)
            .expect("retained metadata");
        let released_before = TABLE.meta_of(released).expect("released before");
        let retained_before = TABLE.meta_of(retained).expect("retained before");
        let retained_witness = retain_witness(&TABLE, retained);

        let reservation = expect_owner(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[retained_witness]),
        );
        assert_eq!(reservation.release_count(), 1);
        assert_eq!(reservation.retained_count(), 1);
        assert_eq!(
            TABLE.claim(retained, 0),
            Err(ClaimError::Conflict(OWNER_LOCKED))
        );
        assert_eq!(
            TABLE.rotate_meta(retained, 0, 18, 92),
            Err(ResTableError::Locked)
        );

        let mut observed = [
            ResGroupExitResourceWitness {
                res: released,
                owner,
                generation: released_before.generation,
                action: ResGroupExitTerminalAction::Release,
            },
            retained_witness,
        ];
        observed.sort_by_key(|witness| witness.res.0);
        assert!(reservation.matches_observed(&observed));
        observed[0].generation = observed[0].generation.wrapping_add(1).max(1);
        assert!(!reservation.matches_observed(&observed));

        let committed = reservation.commit_release_for_reversible_release();
        assert_eq!(committed.released, 1);
        assert_eq!(committed.retained, 1);
        assert_eq!(TABLE.owner_of(released), Some(0));
        assert_ne!(
            TABLE.meta_of(released).expect("released after").generation,
            released_before.generation
        );
        assert_eq!(TABLE.owner_of(retained), Some(0));
        assert_eq!(TABLE.meta_of(retained), Some(retained_before));
    }

    #[test]
    fn group_exit_retains_exact_external_owner_without_transferring_authority() {
        static TABLE: ResTable<32> = ResTable::new();
        let exiting_owner = 0x9111;
        let external_owner = 0x9222;
        let released = ResId::make(0x07, 3);
        let retained = ResId::make(0x07, 4);
        TABLE.claim(released, exiting_owner).expect("release claim");
        TABLE
            .claim(retained, external_owner)
            .expect("external retain claim");
        TABLE
            .rotate_meta(retained, external_owner, 19, 119)
            .expect("external retained metadata");
        let retained_before = TABLE.meta_of(retained).expect("retained before");
        let retained_witness = retain_witness(&TABLE, retained);

        let reservation = expect_owner(
            TABLE.begin_group_exit_reservation_with_retained(&[exiting_owner], &[retained_witness]),
        );
        assert_eq!(reservation.release_count(), 1);
        assert_eq!(reservation.retained_count(), 1);
        assert_eq!(
            TABLE.release(retained, external_owner),
            Err(ResTableError::Locked)
        );

        let committed = reservation.commit_release_for_reversible_release();
        assert_eq!(committed.released, 1);
        assert_eq!(committed.retained, 1);
        assert_eq!(TABLE.owner_of(released), Some(0));
        assert_eq!(TABLE.owner_of(retained), Some(external_owner));
        assert_eq!(TABLE.meta_of(retained), Some(retained_before));
    }

    #[test]
    fn group_exit_retained_witness_rejects_invalid_mismatch_duplicate_and_release_overlap() {
        static TABLE: ResTable<32> = ResTable::new();
        let owner = 0x9201;
        let retained = ResId::make(9, 1);
        let released = ResId::make(9, 2);
        TABLE.claim(retained, 0).expect("retained claim");
        TABLE.claim(released, owner).expect("released claim");
        let witness = retain_witness(&TABLE, retained);

        let mut zero_generation = witness;
        zero_generation.generation = 0;
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[zero_generation]),
            Err(ResGroupExitReservationError::InvalidWitnessSet)
        ));
        let mut wrong_declared_owner = witness;
        wrong_declared_owner.owner = owner;
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[wrong_declared_owner]),
            Err(ResGroupExitReservationError::Race)
        ));
        let mut wrong_action = witness;
        wrong_action.action = ResGroupExitTerminalAction::Release;
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[wrong_action]),
            Err(ResGroupExitReservationError::InvalidWitnessSet)
        ));
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[witness, witness]),
            Err(ResGroupExitReservationError::InvalidWitnessSet)
        ));

        let mut wrong_generation = witness;
        wrong_generation.generation = wrong_generation.generation.wrapping_add(1).max(1);
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[wrong_generation]),
            Err(ResGroupExitReservationError::Race)
        ));
        assert_eq!(TABLE.owner_of(retained), Some(0));

        let release_overlap = ResGroupExitResourceWitness {
            res: released,
            owner: 0,
            generation: TABLE.meta_of(released).expect("release meta").generation,
            action: ResGroupExitTerminalAction::RetainLocked,
        };
        assert!(matches!(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[release_overlap]),
            Err(ResGroupExitReservationError::Race)
        ));
        assert_eq!(TABLE.owner_of(released), Some(owner));
        assert_eq!(TABLE.owner_of(retained), Some(0));
    }

    #[test]
    fn group_exit_required_witness_subset_is_exact_without_requiring_full_owner_inventory() {
        static TABLE: ResTable<32> = ResTable::new();
        let owner = 0x9501;
        let required_release = ResId::make(12, 1);
        let unrelated_release = ResId::make(12, 2);
        let retained = ResId::make(12, 3);
        TABLE
            .claim(required_release, owner)
            .expect("required release");
        TABLE
            .claim(unrelated_release, owner)
            .expect("unrelated release");
        TABLE.claim(retained, 0).expect("retained claim");
        let retained_witness = retain_witness(&TABLE, retained);
        let release_meta = TABLE.meta_of(required_release).expect("release meta");
        let reservation = expect_owner(
            TABLE.begin_group_exit_reservation_with_retained(&[owner], &[retained_witness]),
        );
        let mut required = [
            ResGroupExitResourceWitness {
                res: required_release,
                owner,
                generation: release_meta.generation,
                action: ResGroupExitTerminalAction::Release,
            },
            retained_witness,
        ];
        required.sort_by_key(|witness| witness.res.0);
        assert!(reservation.contains_required_witnesses(&required));
        assert!(!reservation.matches_observed(&required));
        required[0].generation = required[0].generation.wrapping_add(1).max(1);
        assert!(!reservation.contains_required_witnesses(&required));
        reservation.abort();
    }

    #[test]
    fn group_exit_duplicate_resid_slots_fail_closed_and_restore_every_slot() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0x9601;
        let res = ResId::make(13, 1);
        TABLE.claim(res, owner).expect("original claim");
        let original_index = ResTable::<16>::probe_start(res);
        let duplicate_index = (original_index + 1) % 16;
        let original_slot = TABLE.slots[original_index].load(Ordering::Acquire);
        let original_meta = TABLE.meta[original_index].load(Ordering::Acquire);
        assert_eq!(TABLE.slots[duplicate_index].load(Ordering::Acquire), 0);
        TABLE.slots[duplicate_index].store(original_slot, Ordering::Release);
        TABLE.meta[duplicate_index].store(original_meta, Ordering::Release);

        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::Race)
        ));
        assert_eq!(
            TABLE.slots[original_index].load(Ordering::Acquire),
            original_slot
        );
        assert_eq!(
            TABLE.slots[duplicate_index].load(Ordering::Acquire),
            original_slot
        );
        assert_eq!(
            TABLE.meta[original_index].load(Ordering::Acquire),
            original_meta
        );
        assert_eq!(
            TABLE.meta[duplicate_index].load(Ordering::Acquire),
            original_meta
        );
        assert_eq!(
            TABLE.group_exit_state.load(Ordering::Acquire),
            GROUP_EXIT_IDLE
        );
    }

    #[test]
    fn transfer_rejects_unowned_and_internal_lock_owner_values() {
        static TABLE: ResTable<16> = ResTable::new();
        let res = ResId::make(6, 1);
        TABLE.claim(res, 0xA001).unwrap();
        assert_eq!(
            TABLE.transfer(res, 0, 0xA001),
            Err(ResTableError::OwnerMismatch)
        );
        assert_eq!(
            TABLE.transfer(res, OWNER_LOCKED, 0xA001),
            Err(ResTableError::OwnerMismatch)
        );
        assert_eq!(
            TABLE.transfer(res, 0xA001, 0),
            Err(ResTableError::OwnerMismatch)
        );
        assert_eq!(
            TABLE.transfer(res, 0xA001, OWNER_LOCKED),
            Err(ResTableError::OwnerMismatch)
        );
        assert_eq!(TABLE.owner_of(res), Some(0xA001));
    }

    #[test]
    fn endpoint_group_pin_requires_actual_table_and_preserves_public_auth_boundary() {
        let table = ResTable::<16>::new();
        let other = ResTable::<16>::new();
        let resource = ResId::make(7, 0x00af_7001);
        let owner = 0x4759;
        let pin = table
            .claim_with_publication_custody(resource, owner)
            .unwrap()
            .complete_publication_with_dependency_pin();
        let other_pin = other
            .claim_with_publication_custody(resource, owner)
            .unwrap()
            .complete_publication_with_dependency_pin();
        let witness = pin.sole_release_dependency_exact().unwrap();
        let extra = table
            .pin_dependency_authority(resource, witness.authority)
            .unwrap();
        assert!(pin.sole_release_dependency_exact().is_none());
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[owner],
                    &[owner],
                    &[],
                    &[witness]
                )
                .is_err()
        );
        drop(extra);
        let reservation = expect_owner(
            table.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &[witness],
            ),
        );
        // The rejected extra-pin reservation above consumed table's first
        // epoch. Give the other real table one reversible aborted reservation.
        drop(expect_owner(
            other.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &[other_pin.sole_release_dependency_exact().unwrap()],
            ),
        ));
        let other_reservation = expect_owner(
            other.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &[other_pin.sole_release_dependency_exact().unwrap()],
            ),
        );
        assert_eq!(reservation.epoch(), other_reservation.epoch());
        assert!(!pin.sole_release_reservation_matches_exact(&other_reservation));
        assert!(pin.sole_release_reservation_matches_exact(&reservation));
        assert_eq!(table.authority_snapshot_of(resource), None);
        assert!(pin.sole_release_dependency_exact().is_none());
        pin.retire_dependency_in_group_infallible(&reservation);
        assert_eq!(table.authority_snapshot_of(resource), None);
        let committed = reservation.commit_release_terminal_infallible();
        assert!(committed.matches_reclaim_context(&table, committed.receipt.epoch));
        committed.complete_after_cleanup();
        assert_eq!(table.owner_of(resource), Some(0));
        drop(other_reservation);
        drop(other_pin);
        other.release(resource, owner).unwrap();
    }

    #[test]
    fn endpoint_group_extent_journal_rejects_substitution_and_defers_res_reuse() {
        let table = ResTable::<16>::new();
        let other = ResTable::<16>::new();
        let base = ResId::make(0, 0x00af_8000);
        let owner = 0x475A;
        let mut group = table
            .claim_fresh_contiguous_group_dependency_authority(base, 3, owner)
            .unwrap();
        let other_group = other
            .claim_fresh_contiguous_group_dependency_authority(base, 3, owner)
            .unwrap();
        let mut dependencies = Vec::new();
        assert!(group.append_release_dependencies_exact(&mut dependencies));
        assert_eq!(dependencies.len(), 3);
        assert!(
            dependencies
                .iter()
                .enumerate()
                .all(|(offset, witness)| witness.res
                    == ResId::make(0, base.payload() + offset as u32)
                    && witness.armed_count == 1
                    && witness.terminal_count == 0)
        );
        let mut expected_tuples = Vec::new();
        assert!(group.for_each_authority_tuple_exact(|tuple| expected_tuples.push(tuple)));
        let mut reservation = expect_owner(
            table.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &dependencies,
            ),
        );
        let other_reservation = expect_owner(
            other.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &dependencies,
            ),
        );
        assert!(!group.for_each_reserved_authority_tuple_exact(&other_reservation, |_| {}));
        let mut actual_tuples = Vec::new();
        assert!(
            group.for_each_reserved_authority_tuple_exact(&reservation, |tuple| actual_tuples
                .push(tuple))
        );
        assert_eq!(actual_tuples, expected_tuples);
        assert!(!group.resident_exact());
        assert!(
            dependencies
                .iter()
                .all(|witness| table.authority_snapshot_of(witness.res).is_none())
        );
        // Deliberately mutate private retained inputs as negative fixtures.
        for mutation in 0..9 {
            let original = reservation.resources[1];
            let epoch = group.group.group_authority_epoch;
            let digest = group.group.group_authority_digest;
            let count = group.group.page_count;
            match mutation {
                0 => reservation.resources[1].incarnation += 1,
                1 => reservation.resources[1].original_meta ^= 1,
                2 => reservation.resources[1].action = ResGroupExitTerminalAction::RetainLocked,
                3 => reservation.resources[1].dependency_count_before = 2,
                4 => reservation.resources[1].dependency_count_after = 1,
                5 => group.group.group_authority_epoch += 1,
                6 => group.group.group_authority_digest = abi::proof::Digest256::zero(),
                7 => group.group.page_count = 2,
                _ => table.dependency_pins[original.idx].store(2, Ordering::Release),
            }
            let rejected = !group.for_each_reserved_authority_tuple_exact(&reservation, |_| {});
            reservation.resources[1] = original;
            group.group.group_authority_epoch = epoch;
            group.group.group_authority_digest = digest;
            group.group.page_count = count;
            table.dependency_pins[original.idx].store(1, Ordering::Release);
            assert!(rejected, "mutation {mutation}");
            assert!(group.for_each_reserved_authority_tuple_exact(&reservation, |_| {}));
        }
        group.retire_dependencies_in_group_infallible(&reservation);
        assert!(!group.for_each_reserved_authority_tuple_exact(&reservation, |_| {}));
        assert!(
            reservation
                .resources
                .iter()
                .all(|entry| table.dependency_pins[entry.idx].load(Ordering::Acquire) == 0)
        );
        drop(group); // already disarmed; cannot independently release locked RES
        let committed = reservation.commit_release_terminal_infallible();
        assert!(
            dependencies
                .iter()
                .all(|witness| table.authority_snapshot_of(witness.res).is_none())
        );
        committed.complete_after_cleanup();
        assert!(
            dependencies
                .iter()
                .all(|witness| table.owner_of(witness.res) == Some(0))
        );
        drop(other_reservation);
        drop(other_group);
    }

    #[test]
    fn endpoint_group_extent_missing_or_extra_dependencies_abort_without_unpinning() {
        let table = ResTable::<16>::new();
        let base = ResId::make(0, 0x00af_9000);
        let owner = 0x475B;
        let group = table
            .claim_fresh_contiguous_group_dependency_authority(base, 3, owner)
            .unwrap();
        let mut dependencies = Vec::new();
        assert!(group.append_release_dependencies_exact(&mut dependencies));
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[owner],
                    &[owner],
                    &[],
                    &dependencies[..2]
                )
                .is_err()
        );
        let extra = table
            .pin_dependency_authority(dependencies[2].res, dependencies[2].authority)
            .unwrap();
        assert!(
            table
                .begin_group_exit_reservation_for_root_members_with_dependencies(
                    &[owner],
                    &[owner],
                    &[],
                    &dependencies
                )
                .is_err()
        );
        assert!(group.resident_exact());
        drop(extra);
        let reservation = expect_owner(
            table.begin_group_exit_reservation_for_root_members_with_dependencies(
                &[owner],
                &[owner],
                &[],
                &dependencies,
            ),
        );
        assert!(group.for_each_reserved_authority_tuple_exact(&reservation, |_| {}));
        drop(reservation);
        assert!(group.resident_exact());
        drop(group);
        assert!(
            dependencies
                .iter()
                .all(|witness| table.owner_of(witness.res) == Some(0))
        );
    }

    #[test]
    fn fresh_contiguous_group_rejects_already_owned_member_and_retires_prefix() {
        static TABLE: ResTable<16> = ResTable::new();
        const OWNER: u32 = 0xA304;
        let base = ResId::make(0, 0x401);
        let second = ResId::make(0, base.payload() + 1);
        TABLE
            .claim(second, OWNER)
            .expect("pre-existing page authority");

        assert!(matches!(
            TABLE.claim_fresh_contiguous_group_dependency_authority(base, 3, OWNER,),
            Err(ResTableError::OwnerMismatch)
        ));
        assert_eq!(TABLE.owner_of(base), Some(0));
        assert_eq!(TABLE.owner_of(second), Some(OWNER));
        TABLE
            .release(second, OWNER)
            .expect("pre-existing page stayed independently owned");
    }

    #[test]
    fn fresh_contiguous_group_owns_and_retires_every_res_incarnation() {
        static TABLE: ResTable<16> = ResTable::new();
        const OWNER: u32 = 0xA305;
        let base = ResId::make(0, 0x501);
        let group = TABLE
            .claim_fresh_contiguous_group_dependency_authority(base, 4, OWNER)
            .expect("fresh group");
        assert!(group.resident_exact());
        assert_ne!(group.group_authority_epoch(), 0);
        assert!(!group.group_authority_digest().is_zero());
        for offset in 0..4 {
            assert_eq!(
                TABLE.owner_of(ResId::make(0, base.payload() + offset)),
                Some(OWNER)
            );
        }
        drop(group);
        for offset in 0..4 {
            assert_eq!(
                TABLE.owner_of(ResId::make(0, base.payload() + offset)),
                Some(0)
            );
        }
    }

    #[test]
    fn group_exit_epoch_overflow_clears_installing_fence() {
        static TABLE: ResTable<16> = ResTable::new();
        let owner = 0xB001;
        let res = ResId::make(7, 1);
        TABLE.claim(res, owner).unwrap();
        TABLE.group_exit_epoch.store(u64::MAX, Ordering::Release);
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[owner]),
            Err(ResGroupExitReservationError::EpochExhausted)
        ));
        assert_eq!(
            TABLE.group_exit_state.load(Ordering::Acquire),
            GROUP_EXIT_IDLE
        );
        assert_eq!(TABLE.group_exit_owner_count.load(Ordering::Acquire), 0);
        assert!(TABLE.rotate_meta(res, owner, 12, 321).is_ok());
    }

    /// The clean-up of a program that could not be loaded kept its proof, a
    /// pin on another process's row, while it asked for the exit. It was
    /// refused every time, and so was everybody else's exit meanwhile.
    #[test]
    fn a_pin_on_any_row_keeps_every_exit_waiting_until_it_is_let_go() {
        static TABLE: ResTable<16> = ResTable::new();
        const CREATOR: u32 = 41;
        const UNFINISHED: u32 = 42;
        let endpoint = ResId::make(0xA, CREATOR);
        TABLE.claim(endpoint, CREATOR).unwrap();
        TABLE.claim(ResId::make(0, 7), UNFINISHED).unwrap();
        let proof = TABLE
            .pin_authority(endpoint, TABLE.authority_snapshot_of(endpoint).unwrap())
            .unwrap();
        for _ in 0..3 {
            assert!(TABLE.begin_group_exit_reservation(&[UNFINISHED]).is_err());
        }
        drop(proof);
        assert!(matches!(
            TABLE.begin_group_exit_reservation(&[UNFINISHED]),
            Ok(ResGroupExitReservationBegin::Owner(_))
        ));
    }

    #[test]
    fn a_release_that_cannot_give_up_outlasts_the_exit_that_refuses_it() {
        static TABLE: ResTable<16> = ResTable::new();
        let creator = 0xB004;
        let res = ResId::make(9, 2);
        TABLE.claim(res, creator).unwrap();
        let authority = TABLE.authority_snapshot_of(res).unwrap();
        TABLE
            .group_exit_state
            .store(GROUP_EXIT_INSTALLING, Ordering::Release);
        assert!(matches!(
            TABLE.reserve_authority(res, authority),
            Err(ResTableError::Locked)
        ));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(2));
                TABLE.clear_group_exit_fence();
            });
            let guard = TABLE
                .reserve_authority_outlasting_an_exit(res, authority)
                .expect("the exit ends");
            assert!(guard.matches_authority_exact(res, authority));
            guard.commit_release();
        });
        assert_eq!(TABLE.owner_of(res), Some(0));
        // Every other refusal is final at once.
        assert!(matches!(
            TABLE.reserve_authority_outlasting_an_exit(res, authority),
            Err(ResTableError::OwnerMismatch)
        ));
    }

    /// Under load a start was given up in the middle: it held sixteen pages one
    /// after another, and an exit that had to wait for it anyway refused one.
    #[test]
    fn an_exit_that_must_wait_does_not_refuse_the_next_step_of_whom_it_waits_for() {
        static TABLE: ResTable<16> = ResTable::new();
        let (loader, exiting) = (0xB005, 0xB006);
        let (first, second) = (ResId::make(9, 3), ResId::make(9, 4));
        TABLE.claim(first, loader).unwrap();
        TABLE.claim(second, loader).unwrap();
        let held = TABLE
            .pin_authority(first, TABLE.authority_snapshot_of(first).unwrap())
            .unwrap();
        let next = TABLE.authority_snapshot_of(second).unwrap();
        let done = core::sync::atomic::AtomicBool::new(false);
        let asked = core::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    assert_eq!(
                        TABLE.begin_group_exit_reservation(&[exiting]).err(),
                        Some(ResGroupExitReservationError::Race)
                    );
                    asked.fetch_add(1, Ordering::Release);
                }
            });
            while asked.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            let refused = (0..20_000)
                .filter(|_| TABLE.pin_authority_unless_closed(second, next).is_err())
                .count();
            done.store(true, Ordering::Release);
            assert_eq!(refused, 0);
        });
        drop(held);
        assert!(TABLE.begin_group_exit_reservation(&[exiting]).is_ok());
    }

    #[test]
    fn group_exit_fence_refusals_are_counted_for_their_callers() {
        static TABLE: ResTable<16> = ResTable::new();
        let (bystander, exiting) = (0xB002, 0xB003);
        let res = ResId::make(9, 1);
        TABLE.claim(res, bystander).unwrap();
        let start = TABLE.owner_fence_refusals();
        assert!(TABLE.begin_owner_operation(&[bystander]).is_ok());
        assert_eq!(TABLE.owner_fence_refusals(), start);
        // While a group exit installs its fence, every owner is refused.
        TABLE
            .group_exit_state
            .store(GROUP_EXIT_INSTALLING, Ordering::Release);
        assert!(TABLE.begin_owner_operation(&[bystander]).is_err());
        assert_eq!(TABLE.owner_fence_refusals(), start + 1);
        // A claim says so. It must not name an owner it never looked for: the
        // page allocator stops the machine when a fresh page has one.
        assert_eq!(
            TABLE.claim(ResId::make(0, 0x4001), bystander),
            Err(ClaimError::Fenced)
        );
        assert_eq!(TABLE.owner_fence_refusals(), start + 2);
        // Once it is active, only the exiting owners are.
        TABLE.group_exit_owners[0].store(exiting, Ordering::Release);
        TABLE.group_exit_owner_count.store(1, Ordering::Release);
        TABLE
            .group_exit_state
            .store(GROUP_EXIT_ACTIVE, Ordering::Release);
        assert!(TABLE.begin_owner_operation(&[bystander]).is_ok());
        assert!(TABLE.begin_owner_operation(&[exiting]).is_err());
        assert_eq!(TABLE.owner_fence_refusals(), start + 3);
        TABLE.clear_group_exit_fence();
        // A refusal for any other reason leaves the count as it was.
        assert!(TABLE.rotate_meta(res, exiting, 12, 321).is_err());
        let mut stale = TABLE.authority_snapshot_of(res).unwrap();
        assert!(TABLE.pin_authority_unless_closed(res, stale).is_ok());
        stale.incarnation += 1;
        assert_eq!(
            TABLE.pin_authority_unless_closed(res, stale).err(),
            Some(false)
        );
        assert!(TABLE.rotate_meta(res, bystander, 12, 321).is_ok());
        assert_eq!(TABLE.owner_fence_refusals(), start + 3);
    }
}
