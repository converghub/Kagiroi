//! Bounded, generation-exact custody for dynamically allocated namespaces.
//!
//! Namespace identity and lifecycle are libOS policy. Cleanup authority is
//! represented only by non-Copy owners; raw PID/digest tuples are identity
//! guards and can never release or quarantine a registry slot.

use spin::Mutex;

pub(crate) const FIRST_DYNAMIC_NAMESPACE_ID_V1: u16 = 100;
pub(crate) const LAST_DYNAMIC_NAMESPACE_ID_V1: u16 = 0x7fff;
pub(crate) const DYNAMIC_NAMESPACE_SLOT_COUNT_V1: usize =
    LAST_DYNAMIC_NAMESPACE_ID_V1 as usize - FIRST_DYNAMIC_NAMESPACE_ID_V1 as usize + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamespaceLeaseErrorV1 {
    Exhausted,
    InvalidNamespaceId,
    InvalidDynamicPid,
    ZeroPlanDigest,
    WrongState,
    StaleLease,
    BindingMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NamespaceLeasePostTeardownReclaimDispositionV1 {
    ReleasedPublishedBound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NamespaceLeaseIdentityV1 {
    pub namespace_id: u32,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NamespaceSlotStateV1 {
    Vacant,
    Reserved,
    Published {
        pid: u32,
        plan_digest: [u8; 32],
    },
    /// An unexpected prepublication-owner Drop is deny-closed and cannot be
    /// reclaimed from a copied tuple. Correct product paths transfer the live
    /// owner into the cleanup ledger before any unwind frontier.
    QuarantinedPrepublication,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NamespaceSlotV1 {
    generation: u64,
    state: NamespaceSlotStateV1,
}

impl NamespaceSlotV1 {
    const INITIAL: Self = Self {
        generation: 0,
        state: NamespaceSlotStateV1::Vacant,
    };

    fn release_or_retire(&mut self) {
        self.state = if self.generation == u64::MAX {
            NamespaceSlotStateV1::Retired
        } else {
            NamespaceSlotStateV1::Vacant
        };
    }
}

pub(crate) struct NamespaceLeaseRegistryV1<const N: usize> {
    slots: Mutex<[NamespaceSlotV1; N]>,
}

impl<const N: usize> NamespaceLeaseRegistryV1<N> {
    pub(crate) const fn new() -> Self {
        assert!(N > 0);
        assert!(N <= DYNAMIC_NAMESPACE_SLOT_COUNT_V1);
        Self {
            slots: Mutex::new([NamespaceSlotV1::INITIAL; N]),
        }
    }

    pub(crate) fn reserve(&self) -> Result<NamespaceLeaseV1<'_, N>, NamespaceLeaseErrorV1> {
        let mut slots = self.slots.lock();
        for (index, slot) in slots.iter_mut().enumerate() {
            if slot.state != NamespaceSlotStateV1::Vacant {
                continue;
            }
            let Some(generation) = slot.generation.checked_add(1) else {
                slot.state = NamespaceSlotStateV1::Retired;
                continue;
            };
            let index = u16::try_from(index).expect("bounded namespace slot index");
            let namespace_id = FIRST_DYNAMIC_NAMESPACE_ID_V1
                .checked_add(index)
                .expect("bounded namespace identity");
            slot.generation = generation;
            slot.state = NamespaceSlotStateV1::Reserved;
            return Ok(NamespaceLeaseV1 {
                registry: self,
                namespace_id,
                generation,
                active: true,
            });
        }
        Err(NamespaceLeaseErrorV1::Exhausted)
    }

    fn slot_index(&self, namespace_id: u32) -> Result<usize, NamespaceLeaseErrorV1> {
        let first = u32::from(FIRST_DYNAMIC_NAMESPACE_ID_V1);
        let last = first
            .checked_add(u32::try_from(N - 1).expect("bounded namespace capacity"))
            .expect("bounded namespace range");
        if namespace_id < first || namespace_id > last {
            return Err(NamespaceLeaseErrorV1::InvalidNamespaceId);
        }
        usize::try_from(namespace_id - first).map_err(|_| NamespaceLeaseErrorV1::InvalidNamespaceId)
    }

    fn validate_reserved_exact(
        &self,
        identity: NamespaceLeaseIdentityV1,
    ) -> Result<(), NamespaceLeaseErrorV1> {
        let index = self.slot_index(identity.namespace_id)?;
        let slots = self.slots.lock();
        let slot = &slots[index];
        if slot.generation != identity.generation {
            return Err(NamespaceLeaseErrorV1::StaleLease);
        }
        if slot.state != NamespaceSlotStateV1::Reserved {
            return Err(NamespaceLeaseErrorV1::WrongState);
        }
        Ok(())
    }

    fn publish_exact(
        &self,
        identity: NamespaceLeaseIdentityV1,
        pid: u32,
        plan_digest: [u8; 32],
    ) -> Result<(), NamespaceLeaseErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return Err(NamespaceLeaseErrorV1::InvalidDynamicPid);
        }
        if plan_digest.iter().all(|byte| *byte == 0) {
            return Err(NamespaceLeaseErrorV1::ZeroPlanDigest);
        }
        let index = self.slot_index(identity.namespace_id)?;
        let mut slots = self.slots.lock();
        let slot = &mut slots[index];
        if slot.generation != identity.generation {
            return Err(NamespaceLeaseErrorV1::StaleLease);
        }
        if slot.state != NamespaceSlotStateV1::Reserved {
            return Err(NamespaceLeaseErrorV1::WrongState);
        }
        slot.state = NamespaceSlotStateV1::Published { pid, plan_digest };
        Ok(())
    }

    fn abort_reserved_exact(
        &self,
        identity: NamespaceLeaseIdentityV1,
    ) -> Result<(), NamespaceLeaseErrorV1> {
        let index = self.slot_index(identity.namespace_id)?;
        let mut slots = self.slots.lock();
        let slot = &mut slots[index];
        if slot.generation != identity.generation {
            return Err(NamespaceLeaseErrorV1::StaleLease);
        }
        if slot.state != NamespaceSlotStateV1::Reserved {
            return Err(NamespaceLeaseErrorV1::WrongState);
        }
        slot.release_or_retire();
        Ok(())
    }

    fn reclaim_published_exact(
        &self,
        identity: NamespaceLeaseIdentityV1,
        pid: u32,
        plan_digest: [u8; 32],
    ) -> Result<NamespaceLeasePostTeardownReclaimDispositionV1, NamespaceLeaseErrorV1> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return Err(NamespaceLeaseErrorV1::InvalidDynamicPid);
        }
        if plan_digest.iter().all(|byte| *byte == 0) {
            return Err(NamespaceLeaseErrorV1::ZeroPlanDigest);
        }
        let index = self.slot_index(identity.namespace_id)?;
        let mut slots = self.slots.lock();
        let slot = &mut slots[index];
        if slot.generation != identity.generation {
            return Err(NamespaceLeaseErrorV1::StaleLease);
        }
        match slot.state {
            NamespaceSlotStateV1::Published {
                pid: bound_pid,
                plan_digest: bound_digest,
            } if bound_pid == pid && bound_digest == plan_digest => {
                slot.release_or_retire();
                Ok(NamespaceLeasePostTeardownReclaimDispositionV1::ReleasedPublishedBound)
            }
            NamespaceSlotStateV1::Published { .. } => Err(NamespaceLeaseErrorV1::BindingMismatch),
            NamespaceSlotStateV1::Vacant
            | NamespaceSlotStateV1::Reserved
            | NamespaceSlotStateV1::QuarantinedPrepublication
            | NamespaceSlotStateV1::Retired => Err(NamespaceLeaseErrorV1::WrongState),
        }
    }

    fn quarantine_unexpected_prepublication_drop(&self, identity: NamespaceLeaseIdentityV1) {
        let Ok(index) = self.slot_index(identity.namespace_id) else {
            return;
        };
        let mut slots = self.slots.lock();
        let slot = &mut slots[index];
        if slot.generation == identity.generation && slot.state == NamespaceSlotStateV1::Reserved {
            slot.state = NamespaceSlotStateV1::QuarantinedPrepublication;
        }
    }
}

pub(crate) struct NamespaceLeaseV1<'a, const N: usize> {
    registry: &'a NamespaceLeaseRegistryV1<N>,
    namespace_id: u16,
    generation: u64,
    active: bool,
}

pub(crate) enum NamespaceLeasePublishAttemptV1<'a, const N: usize> {
    Published(NamespaceLeaseCleanupOwnerV1<'a, N>),
    Retained {
        owner: NamespaceLeaseV1<'a, N>,
        error: NamespaceLeaseErrorV1,
    },
}

pub(crate) enum NamespaceLeaseAbortAttemptV1<'a, const N: usize> {
    Aborted,
    Retained {
        owner: NamespaceLeaseV1<'a, N>,
        error: NamespaceLeaseErrorV1,
    },
}

impl<'a, const N: usize> NamespaceLeaseV1<'a, N> {
    pub(crate) fn identity(&self) -> NamespaceLeaseIdentityV1 {
        NamespaceLeaseIdentityV1 {
            namespace_id: u32::from(self.namespace_id),
            generation: self.generation,
        }
    }

    pub(crate) fn domain_id(&self) -> u16 {
        self.namespace_id
    }

    pub(crate) fn validate_reserved_exact(
        &self,
        expected: NamespaceLeaseIdentityV1,
    ) -> Result<(), NamespaceLeaseErrorV1> {
        if !self.active {
            return Err(NamespaceLeaseErrorV1::WrongState);
        }
        if self.identity() != expected {
            return Err(NamespaceLeaseErrorV1::BindingMismatch);
        }
        self.registry.validate_reserved_exact(expected)
    }

    pub(crate) fn publish(
        mut self,
        pid: u32,
        plan_digest: [u8; 32],
    ) -> NamespaceLeasePublishAttemptV1<'a, N> {
        let identity = self.identity();
        if let Err(error) = self.registry.publish_exact(identity, pid, plan_digest) {
            return NamespaceLeasePublishAttemptV1::Retained { owner: self, error };
        }
        self.active = false;
        NamespaceLeasePublishAttemptV1::Published(NamespaceLeaseCleanupOwnerV1 {
            registry: self.registry,
            identity,
            pid,
            plan_digest,
            active: true,
        })
    }

    pub(crate) fn abort_precommit(mut self) -> NamespaceLeaseAbortAttemptV1<'a, N> {
        let identity = self.identity();
        if let Err(error) = self.registry.abort_reserved_exact(identity) {
            return NamespaceLeaseAbortAttemptV1::Retained { owner: self, error };
        }
        self.active = false;
        NamespaceLeaseAbortAttemptV1::Aborted
    }
}

impl<const N: usize> Drop for NamespaceLeaseV1<'_, N> {
    fn drop(&mut self) {
        if self.active {
            self.registry
                .quarantine_unexpected_prepublication_drop(self.identity());
            self.active = false;
        }
    }
}

#[must_use = "published namespace cleanup custody must reach exact target teardown"]
pub(crate) struct NamespaceLeaseCleanupOwnerV1<'a, const N: usize> {
    registry: &'a NamespaceLeaseRegistryV1<N>,
    identity: NamespaceLeaseIdentityV1,
    pid: u32,
    plan_digest: [u8; 32],
    active: bool,
}

pub(crate) enum NamespaceLeaseCleanupAttemptV1<'a, const N: usize> {
    Reclaimed(NamespaceLeasePostTeardownReclaimDispositionV1),
    Retained {
        owner: NamespaceLeaseCleanupOwnerV1<'a, N>,
        error: NamespaceLeaseErrorV1,
    },
}

impl<'a, const N: usize> NamespaceLeaseCleanupOwnerV1<'a, N> {
    pub(crate) fn identity(&self) -> NamespaceLeaseIdentityV1 {
        self.identity
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn plan_digest(&self) -> [u8; 32] {
        self.plan_digest
    }

    pub(crate) fn reclaim_after_target_teardown_exact(
        mut self,
        expected_identity: NamespaceLeaseIdentityV1,
        expected_pid: u32,
        expected_plan_digest: [u8; 32],
    ) -> NamespaceLeaseCleanupAttemptV1<'a, N> {
        if !self.active
            || self.identity != expected_identity
            || self.pid != expected_pid
            || self.plan_digest != expected_plan_digest
        {
            return NamespaceLeaseCleanupAttemptV1::Retained {
                owner: self,
                error: NamespaceLeaseErrorV1::BindingMismatch,
            };
        }
        match self
            .registry
            .reclaim_published_exact(self.identity, self.pid, self.plan_digest)
        {
            Ok(disposition) => {
                self.active = false;
                NamespaceLeaseCleanupAttemptV1::Reclaimed(disposition)
            }
            Err(error) => NamespaceLeaseCleanupAttemptV1::Retained { owner: self, error },
        }
    }
}

impl<const N: usize> Drop for NamespaceLeaseCleanupOwnerV1<'_, N> {
    fn drop(&mut self) {
        if self.active {
            panic!("active namespace lease cleanup owner dropped before exact target teardown");
        }
    }
}

static DYNAMIC_NAMESPACE_LEASES_V1: NamespaceLeaseRegistryV1<DYNAMIC_NAMESPACE_SLOT_COUNT_V1> =
    NamespaceLeaseRegistryV1::new();

pub(crate) type DynamicNamespaceLeaseV1 =
    NamespaceLeaseV1<'static, DYNAMIC_NAMESPACE_SLOT_COUNT_V1>;
pub(crate) type DynamicNamespaceCleanupOwnerV1 =
    NamespaceLeaseCleanupOwnerV1<'static, DYNAMIC_NAMESPACE_SLOT_COUNT_V1>;
pub(crate) type DynamicNamespacePublishAttemptV1 =
    NamespaceLeasePublishAttemptV1<'static, DYNAMIC_NAMESPACE_SLOT_COUNT_V1>;
pub(crate) type DynamicNamespaceAbortAttemptV1 =
    NamespaceLeaseAbortAttemptV1<'static, DYNAMIC_NAMESPACE_SLOT_COUNT_V1>;
pub(crate) type DynamicNamespaceCleanupAttemptV1 =
    NamespaceLeaseCleanupAttemptV1<'static, DYNAMIC_NAMESPACE_SLOT_COUNT_V1>;

pub(crate) fn reserve_namespace_lease_v1() -> Result<DynamicNamespaceLeaseV1, NamespaceLeaseErrorV1>
{
    DYNAMIC_NAMESPACE_LEASES_V1.reserve()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN_A: [u8; 32] = [0xA1; 32];
    const PLAN_B: [u8; 32] = [0xB2; 32];

    fn dynamic_pid(slot: u32, generation: u32) -> u32 {
        (generation << abi::proc::PID_INDEX_BITS_V1) | slot
    }

    fn published_owner<'a>(
        registry: &'a NamespaceLeaseRegistryV1<1>,
        pid: u32,
        digest: [u8; 32],
    ) -> NamespaceLeaseCleanupOwnerV1<'a, 1> {
        match registry.reserve().expect("reserve").publish(pid, digest) {
            NamespaceLeasePublishAttemptV1::Published(owner) => owner,
            NamespaceLeasePublishAttemptV1::Retained { owner, error } => {
                core::mem::forget(owner);
                panic!("publish retained unexpectedly: {error:?}")
            }
        }
    }

    fn reclaim(owner: NamespaceLeaseCleanupOwnerV1<'_, 1>) {
        let identity = owner.identity();
        let pid = owner.pid();
        let digest = owner.plan_digest();
        assert!(matches!(
            owner.reclaim_after_target_teardown_exact(identity, pid, digest),
            NamespaceLeaseCleanupAttemptV1::Reclaimed(
                NamespaceLeasePostTeardownReclaimDispositionV1::ReleasedPublishedBound
            )
        ));
    }

    #[test]
    fn reservation_is_unique_bounded_and_root_is_never_allocated() {
        let registry = NamespaceLeaseRegistryV1::<2>::new();
        let first = registry.reserve().expect("first");
        let second = registry.reserve().expect("second");
        assert_eq!(first.identity().namespace_id, 100);
        assert_eq!(second.identity().namespace_id, 101);
        assert!(matches!(
            registry.reserve(),
            Err(NamespaceLeaseErrorV1::Exhausted)
        ));
        assert!(matches!(
            first.abort_precommit(),
            NamespaceLeaseAbortAttemptV1::Aborted
        ));
        assert!(matches!(
            second.abort_precommit(),
            NamespaceLeaseAbortAttemptV1::Aborted
        ));
    }

    #[test]
    fn unexpected_prepublication_drop_is_typed_quarantine_without_sentinel_identity() {
        let registry = NamespaceLeaseRegistryV1::<1>::new();
        let identity = registry.reserve().expect("reserve").identity();
        assert_eq!(
            registry.slots.lock()[0],
            NamespaceSlotV1 {
                generation: identity.generation,
                state: NamespaceSlotStateV1::QuarantinedPrepublication,
            }
        );
        assert!(matches!(
            registry.reserve(),
            Err(NamespaceLeaseErrorV1::Exhausted)
        ));
    }

    #[test]
    fn publish_errors_are_mutation_zero_and_return_prepublication_owner() {
        let registry = NamespaceLeaseRegistryV1::<1>::new();
        let owner = registry.reserve().expect("reserve");
        let identity = owner.identity();
        let owner = match owner.publish(1, PLAN_A) {
            NamespaceLeasePublishAttemptV1::Retained { owner, error } => {
                assert_eq!(error, NamespaceLeaseErrorV1::InvalidDynamicPid);
                owner
            }
            NamespaceLeasePublishAttemptV1::Published(_) => panic!("invalid pid published"),
        };
        assert_eq!(
            registry.slots.lock()[0].state,
            NamespaceSlotStateV1::Reserved
        );
        let owner = match owner.publish(
            dynamic_pid(abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32, 1),
            [0; 32],
        ) {
            NamespaceLeasePublishAttemptV1::Retained { owner, error } => {
                assert_eq!(error, NamespaceLeaseErrorV1::ZeroPlanDigest);
                owner
            }
            NamespaceLeasePublishAttemptV1::Published(_) => panic!("zero digest published"),
        };
        assert_eq!(owner.identity(), identity);
        assert_eq!(
            registry.slots.lock()[0].state,
            NamespaceSlotStateV1::Reserved
        );
        assert!(matches!(
            owner.abort_precommit(),
            NamespaceLeaseAbortAttemptV1::Aborted
        ));
    }

    #[test]
    fn wrong_generation_pid_digest_and_duplicate_without_owner_are_mutation_zero() {
        let registry = NamespaceLeaseRegistryV1::<1>::new();
        let pid = dynamic_pid(abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32, 2);
        let owner = published_owner(&registry, pid, PLAN_A);
        let identity = owner.identity();
        let owner = match owner.reclaim_after_target_teardown_exact(
            NamespaceLeaseIdentityV1 {
                namespace_id: identity.namespace_id,
                generation: identity.generation + 1,
            },
            pid,
            PLAN_A,
        ) {
            NamespaceLeaseCleanupAttemptV1::Retained { owner, error } => {
                assert_eq!(error, NamespaceLeaseErrorV1::BindingMismatch);
                owner
            }
            NamespaceLeaseCleanupAttemptV1::Reclaimed(_) => panic!("stale generation reclaimed"),
        };
        let owner = match owner.reclaim_after_target_teardown_exact(identity, pid + 1, PLAN_A) {
            NamespaceLeaseCleanupAttemptV1::Retained { owner, error } => {
                assert_eq!(error, NamespaceLeaseErrorV1::BindingMismatch);
                owner
            }
            NamespaceLeaseCleanupAttemptV1::Reclaimed(_) => panic!("wrong pid reclaimed"),
        };
        let owner = match owner.reclaim_after_target_teardown_exact(identity, pid, PLAN_B) {
            NamespaceLeaseCleanupAttemptV1::Retained { owner, error } => {
                assert_eq!(error, NamespaceLeaseErrorV1::BindingMismatch);
                owner
            }
            NamespaceLeaseCleanupAttemptV1::Reclaimed(_) => panic!("wrong digest reclaimed"),
        };
        assert_eq!(
            registry.slots.lock()[0].state,
            NamespaceSlotStateV1::Published {
                pid,
                plan_digest: PLAN_A,
            }
        );
        reclaim(owner);
        assert_eq!(registry.slots.lock()[0].state, NamespaceSlotStateV1::Vacant);
        assert!(matches!(
            registry.reclaim_published_exact(identity, pid, PLAN_A),
            Err(NamespaceLeaseErrorV1::WrongState)
        ));
    }

    #[test]
    fn released_slot_increments_generation_and_never_wraps() {
        let registry = NamespaceLeaseRegistryV1::<1>::new();
        let first = registry.reserve().expect("first");
        let first_identity = first.identity();
        assert!(matches!(
            first.abort_precommit(),
            NamespaceLeaseAbortAttemptV1::Aborted
        ));
        let second = registry.reserve().expect("second");
        assert_eq!(second.identity().generation, first_identity.generation + 1);
        assert!(matches!(
            second.abort_precommit(),
            NamespaceLeaseAbortAttemptV1::Aborted
        ));
        registry.slots.lock()[0].generation = u64::MAX;
        assert!(matches!(
            registry.reserve(),
            Err(NamespaceLeaseErrorV1::Exhausted)
        ));
        assert_eq!(
            registry.slots.lock()[0].state,
            NamespaceSlotStateV1::Retired
        );
    }

    #[test]
    fn owners_are_linear() {
        assert!(core::mem::needs_drop::<NamespaceLeaseV1<'static, 1>>());
        assert!(core::mem::needs_drop::<
            NamespaceLeaseCleanupOwnerV1<'static, 1>,
        >());
    }
}
