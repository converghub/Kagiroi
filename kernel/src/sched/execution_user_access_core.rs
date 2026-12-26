// Allocation-free execution access exclusion for exact user address spaces.
//
// This is policy-free mechanism. Existing nonwaiting writers retain their
// close/rollback contract. A separate core-bound pending writer bars only new
// EL0 return reservations until real readers drain, then acquires that same
// exclusive owner. Ordinary kernel readers remain nonwaiting.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const PHASE_MASK: u64 = 0b11 << 62;
// Pending publication and EL0-return reader increments CAS this same word.
// Kernel readers remain legal in Open and preserve the return-only barrier.
const RETURN_BARRIER: u64 = 1 << 61;
const READER_MASK: u64 = !(PHASE_MASK | RETURN_BARRIER);
const PHASE_OPEN: u64 = 0;
const PHASE_CLOSING: u64 = 0b01 << 62;
const PHASE_EXCLUSIVE: u64 = 0b10 << 62;
const PHASE_QUARANTINED: u64 = 0b11 << 62;
const CLAIM_KIND_MASK: u64 = 0b111 << 61;
const CLAIM_NONCE_MASK: u64 = !CLAIM_KIND_MASK;
const CLAIM_SLOT_EMPTY: u64 = 0;
const CLAIM_SLOT_PREPARING: u64 = 0b001 << 61;
const CLAIM_READER: u64 = 0b010 << 61;
const CLAIM_WRITER: u64 = 0b011 << 61;
const CLAIM_RELEASING: u64 = 0b100 << 61;
const CLAIM_RETURN_RESERVED: u64 = 0b101 << 61;
const CLAIM_ACTIVE_EL0: u64 = 0b110 << 61;
const CLAIM_QUARANTINED: u64 = 0b111 << 61;
const FIRST_NONCE: u64 = 1;
const FIRST_GENERATION: u64 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExecutionUserAccessRootIdentityV1 {
    slot: usize,
    root: u64,
    address_space_incarnation: u64,
    gate_generation: u64,
}

/// One clone admitted to an already published execution root. The child's
/// Proc address revision is unique per PID slot and never reused. It is the
/// publication word; zero revokes the snapshot before slot or address reuse.
struct AdmittedCloneMember {
    revision: AtomicU64,
    pid: AtomicU32,
    root: AtomicU64,
    incarnation: AtomicU64,
    owner: AtomicU32,
    generation: AtomicU64,
}

impl AdmittedCloneMember {
    const fn new() -> Self {
        Self {
            revision: AtomicU64::new(0),
            pid: AtomicU32::new(0),
            root: AtomicU64::new(0),
            incarnation: AtomicU64::new(0),
            owner: AtomicU32::new(0),
            generation: AtomicU64::new(0),
        }
    }

    // Only the kernel's committed clone publication writes this slot. Proc
    // custody excludes detach until the child becomes runnable.
    fn publish(&self, pid: u32, revision: u64, root: u64, incarnation: u64, binding: (u32, u64)) {
        assert!(pid != 0 && revision != 0 && root != 0 && incarnation != 0);
        assert!(binding.0 != 0 && binding.1 != 0 && binding.0 != pid);
        assert_eq!(self.revision.load(Ordering::Acquire), 0);
        self.pid.store(pid, Ordering::Release);
        self.root.store(root, Ordering::Release);
        self.incarnation.store(incarnation, Ordering::Release);
        self.owner.store(binding.0, Ordering::Release);
        self.generation.store(binding.1, Ordering::Release);
        self.revision.store(revision, Ordering::Release);
    }

    fn matches(
        &self,
        pid: u32,
        revision: u64,
        root: u64,
        incarnation: u64,
        binding: (u32, u64),
    ) -> bool {
        revision != 0
            && self.revision.load(Ordering::Acquire) == revision
            && self.pid.load(Ordering::Acquire) == pid
            && self.root.load(Ordering::Acquire) == root
            && self.incarnation.load(Ordering::Acquire) == incarnation
            && self.owner.load(Ordering::Acquire) == binding.0
            && self.generation.load(Ordering::Acquire) == binding.1
            && self.revision.load(Ordering::Acquire) == revision
    }

    // This is only for the owner of an exact, still-closed child. An
    // admitted sibling, or an older occupant of the same slot, must never
    // pass this test. No execution membership is issued by this path.
    fn permits_closed_abort(
        &self,
        child: u32,
        revision: u64,
        expected_child: u32,
        binding: Option<(u32, u64)>,
        attachment_current: impl FnOnce() -> bool,
    ) -> bool {
        child != 0
            && child == expected_child
            && revision != 0
            && binding
                .is_none_or(|(owner, generation)| owner != 0 && owner != child && generation != 0)
            && self.revision.load(Ordering::Acquire) == 0
            && attachment_current()
            && self.revision.load(Ordering::Acquire) == 0
    }

    fn retire(&self, pid: u32) {
        if self.pid.load(Ordering::Acquire) == pid {
            self.revision.store(0, Ordering::Release);
        }
    }
}

/// Long-lived cohort registration custody. `registered` supplies a lower
/// bound for the mutable access epoch, never a reader or writer permit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExecutionUserAccessCohortRegistrationV1 {
    registered: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
    root_generation: u64,
}

impl ExecutionUserAccessRootIdentityV1 {
    #[cfg(test)]
    const fn gate_generation(self) -> u64 {
        self.gate_generation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExecutionUserAccessClaimIdentityV1 {
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
    gate_generation: u64,
    claim_nonce: u64,
    core: usize,
    topology_generation: u64,
}

impl ExecutionUserAccessClaimIdentityV1 {
    #[cfg(test)]
    const fn gate_generation(self) -> u64 {
        self.gate_generation
    }

    #[cfg(test)]
    const fn full_pid(self) -> u32 {
        self.full_pid
    }

    #[cfg(test)]
    const fn claim_nonce(self) -> u64 {
        self.claim_nonce
    }

    #[cfg(test)]
    const fn root(self) -> u64 {
        self.root
    }

    #[cfg(test)]
    const fn address_space_incarnation(self) -> u64 {
        self.address_space_incarnation
    }

    #[cfg(test)]
    const fn address_revision(self) -> u64 {
        self.address_revision
    }

    #[cfg(test)]
    const fn core(self) -> usize {
        self.core
    }

    #[cfg(test)]
    const fn topology_generation(self) -> u64 {
        self.topology_generation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExecutionUserAccessErrorV1 {
    InvalidIdentity,
    InvalidCore,
    CoreOffline,
    CoreSlotBusy,
    ReadersActive,
    UnknownRoot,
    StaleRootGeneration,
    GateClosed,
    Quarantined,
    Capacity,
    NonceExhausted,
    GenerationExhausted,
    ExactOwnerLost,
    IncarnationMismatch,
    RegistryBusy,
}

impl ExecutionUserAccessErrorV1 {
    const fn diagnostic_code(self) -> u64 {
        match self {
            Self::InvalidIdentity => 1,
            Self::InvalidCore => 2,
            Self::CoreOffline => 3,
            Self::CoreSlotBusy => 4,
            Self::ReadersActive => 5,
            Self::UnknownRoot => 6,
            Self::StaleRootGeneration => 7,
            Self::GateClosed => 8,
            Self::Quarantined => 9,
            Self::Capacity => 10,
            Self::NonceExhausted => 11,
            Self::GenerationExhausted => 12,
            Self::ExactOwnerLost => 13,
            Self::IncarnationMismatch => 14,
            Self::RegistryBusy => 15,
        }
    }
}

enum ExecutionUserAccessWriterAttemptV1<'core, const ROOTS: usize, const CORES: usize> {
    Acquired(ExecutionUserAccessWriterOwnerV1<'core, ROOTS, CORES>),
    ReadersActive {
        refreshed_root: ExecutionUserAccessRootIdentityV1,
    },
}

/// Failed pre-copy admission, not an address permission or a retry permit.
/// Keep the actual error until its caller chooses whether to remain pending.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExecutionUserAccessReaderFailureV1(ExecutionUserAccessErrorV1);

impl ExecutionUserAccessReaderFailureV1 {
    pub(crate) fn diagnostic_code(self) -> u64 {
        self.0.diagnostic_code()
    }

    pub(crate) fn is_temporarily_closed(self) -> bool {
        matches!(self.0, ExecutionUserAccessErrorV1::GateClosed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PrepareExecutionUserAccessExclusiveErrorV1 {
    ReadersActive,
    CoreSlotBusy,
    GateClosed,
    StaleGateGeneration,
    AdmissionUnavailable,
    Busy,
}

impl PrepareExecutionUserAccessExclusiveErrorV1 {
    fn from_writer_attempt<const ROOTS: usize, const CORES: usize>(
        attempt: Result<
            ExecutionUserAccessWriterAttemptV1<'_, ROOTS, CORES>,
            ExecutionUserAccessErrorV1,
        >,
    ) -> Result<ExecutionUserAccessWriterOwnerV1<'_, ROOTS, CORES>, Self> {
        match attempt {
            Ok(ExecutionUserAccessWriterAttemptV1::Acquired(owner)) => Ok(owner),
            Ok(ExecutionUserAccessWriterAttemptV1::ReadersActive { .. }) => {
                Err(Self::ReadersActive)
            }
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy) => Err(Self::CoreSlotBusy),
            Err(ExecutionUserAccessErrorV1::GateClosed) => Err(Self::GateClosed),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration) => Err(Self::StaleGateGeneration),
            Err(_) => Err(Self::Busy),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExecutionUserReturnAdmissionDeferredReasonV1 {
    WriterActive,
}

enum ExecutionUserReturnAdmissionAttemptV1<'core, const ROOTS: usize, const CORES: usize> {
    Ready(ExecutionUserAccessReturnReservationOwnerV1<'core, ROOTS, CORES>),
    ReturnAdmissionDeferred {
        reason: ExecutionUserReturnAdmissionDeferredReasonV1,
        writer: ExecutionUserReturnAdmissionDeferredV1<'core, ROOTS, CORES>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExecutionUserReturnAdmissionDeferredPollV1 {
    WriterActive,
    ExactOpen {
        refreshed_root: ExecutionUserAccessRootIdentityV1,
    },
}

/// Observation-only proof that one exact writer generation currently owns a
/// return-admission conflict. It grants no mutation or scheduling authority.
#[derive(Debug)]
pub(crate) struct ExecutionUserReturnAdmissionDeferredV1<
    'core,
    const ROOTS: usize,
    const CORES: usize,
> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    root: u64,
    address_space_incarnation: u64,
    writer: ExecutionUserAccessClaimIdentityV1,
    expected_open_generation: u64,
    _not_send_sync: PhantomData<*mut ()>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExecutionUserAccessWriterSnapshotV1 {
    member: Option<usize>,
    batch_nonce: u64,
    identity: ExecutionUserAccessClaimIdentityV1,
    claim_status: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExecutionUserAccessWriterSnapshotObservationV1 {
    Stable(ExecutionUserAccessWriterSnapshotV1),
    Unstable,
    Missing,
    Mismatch {
        first: ExecutionUserAccessWriterSnapshotV1,
        second: Option<ExecutionUserAccessWriterSnapshotV1>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExecutionUserAccessWriterMetadataV1 {
    full_pid: u32,
    address_revision: u64,
    core: u64,
    topology_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExecutionUserAccessStableWriterObservationV1 {
    Stable(ExecutionUserAccessWriterSnapshotV1),
    Unstable,
    Missing,
    Mismatch,
}

enum ExecutionUserReturnAdmissionGateObservationV1<'core, const ROOTS: usize, const CORES: usize> {
    ExactOpen(ExecutionUserAccessRootIdentityV1),
    WriterActive(ExecutionUserReturnAdmissionDeferredV1<'core, ROOTS, CORES>),
}

#[derive(Debug)]
struct ExecutionUserAccessRootSlotV1 {
    root: AtomicU64,
    address_space_incarnation: AtomicU64,
    cohort_full_pid: AtomicU32,
    cohort_root_generation: AtomicU64,
    generation: AtomicU64,
    control: AtomicU64,
    next_nonce: AtomicU64,
    writer_nonce: AtomicU64,
    writer_pid: AtomicU32,
    writer_address_revision: AtomicU64,
    writer_core: AtomicU64,
    writer_topology_generation: AtomicU64,
}

impl ExecutionUserAccessRootSlotV1 {
    // Requires the registry and either Closing with no owners or Exclusive.
    fn clear_registration(&self) {
        self.root.store(0, Ordering::Release);
        self.address_space_incarnation.store(0, Ordering::Relaxed);
        self.cohort_full_pid.store(0, Ordering::Relaxed);
        self.cohort_root_generation.store(0, Ordering::Relaxed);
    }

    const fn new() -> Self {
        Self {
            root: AtomicU64::new(0),
            address_space_incarnation: AtomicU64::new(0),
            cohort_full_pid: AtomicU32::new(0),
            cohort_root_generation: AtomicU64::new(0),
            generation: AtomicU64::new(FIRST_GENERATION),
            control: AtomicU64::new(PHASE_OPEN),
            next_nonce: AtomicU64::new(FIRST_NONCE),
            writer_nonce: AtomicU64::new(0),
            writer_pid: AtomicU32::new(0),
            writer_address_revision: AtomicU64::new(0),
            writer_core: AtomicU64::new(0),
            writer_topology_generation: AtomicU64::new(0),
        }
    }
}

#[derive(Debug)]
struct ExecutionUserAccessCoreClaimSlotV1 {
    claim_status: AtomicU64,
    full_pid: AtomicU32,
    root: AtomicU64,
    address_space_incarnation: AtomicU64,
    address_revision: AtomicU64,
    gate_generation: AtomicU64,
    topology_generation: AtomicU64,
    batch_nonce: AtomicU64,
}

impl ExecutionUserAccessCoreClaimSlotV1 {
    const fn new() -> Self {
        Self {
            claim_status: AtomicU64::new(CLAIM_SLOT_EMPTY),
            full_pid: AtomicU32::new(0),
            root: AtomicU64::new(0),
            address_space_incarnation: AtomicU64::new(0),
            address_revision: AtomicU64::new(0),
            gate_generation: AtomicU64::new(0),
            topology_generation: AtomicU64::new(0),
            batch_nonce: AtomicU64::new(0),
        }
    }

    fn initialize_preparing_identity(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
        gate_generation: u64,
        topology_generation: u64,
    ) {
        if self.claim_status.load(Ordering::Acquire) != CLAIM_SLOT_PREPARING {
            panic!("execution user-access identity initialization escaped Preparing");
        }
        // Immutable until Empty; the next Preparing owner overwrites it.
        self.batch_nonce.store(0, Ordering::Relaxed);
        self.full_pid.store(full_pid, Ordering::Relaxed);
        self.root.store(root, Ordering::Relaxed);
        self.address_space_incarnation
            .store(address_space_incarnation, Ordering::Relaxed);
        self.address_revision
            .store(address_revision, Ordering::Relaxed);
        self.gate_generation
            .store(gate_generation, Ordering::Relaxed);
        self.topology_generation
            .store(topology_generation, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct ExecutionUserAccessCoreV1<const ROOTS: usize, const CORES: usize> {
    roots: [ExecutionUserAccessRootSlotV1; ROOTS],
    core_claims: [ExecutionUserAccessCoreClaimSlotV1; CORES],
    // Fixed member storage belongs to the one actual per-core batch claim.
    // These are not CPU slots and are never available to scalar admission.
    writer_batch_members: [[ExecutionUserAccessCoreClaimSlotV1; 2]; CORES],
    root_registry_guard: AtomicU64,
}

impl<const ROOTS: usize, const CORES: usize> ExecutionUserAccessCoreV1<ROOTS, CORES> {
    const fn new() -> Self {
        Self {
            roots: [const { ExecutionUserAccessRootSlotV1::new() }; ROOTS],
            core_claims: [const { ExecutionUserAccessCoreClaimSlotV1::new() }; CORES],
            writer_batch_members: [const { [const { ExecutionUserAccessCoreClaimSlotV1::new() }; 2] };
                CORES],
            root_registry_guard: AtomicU64::new(0),
        }
    }

    fn register_root_with_created(
        &self,
        root: u64,
        address_space_incarnation: u64,
    ) -> Result<(ExecutionUserAccessRootIdentityV1, bool), ExecutionUserAccessErrorV1> {
        self.register_root_with_created_cohort(root, address_space_incarnation, 0, 0)
    }

    fn register_root_with_created_cohort(
        &self,
        root: u64,
        address_space_incarnation: u64,
        cohort_full_pid: u32,
        cohort_root_generation: u64,
    ) -> Result<(ExecutionUserAccessRootIdentityV1, bool), ExecutionUserAccessErrorV1> {
        if root == 0
            || address_space_incarnation == 0
            || (cohort_full_pid == 0) != (cohort_root_generation == 0)
        {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        let _registry_guard = RootRegistryGuardV1::try_acquire(&self.root_registry_guard)?;
        for (slot, entry) in self.roots.iter().enumerate() {
            let observed = entry.root.load(Ordering::Acquire);
            if observed == root {
                if entry.address_space_incarnation.load(Ordering::Acquire)
                    != address_space_incarnation
                {
                    return Err(ExecutionUserAccessErrorV1::IncarnationMismatch);
                }
                if entry.cohort_full_pid.load(Ordering::Acquire) != cohort_full_pid
                    || entry.cohort_root_generation.load(Ordering::Acquire)
                        != cohort_root_generation
                {
                    return Err(ExecutionUserAccessErrorV1::RegistryBusy);
                }
                if entry.control.load(Ordering::Acquire) & PHASE_MASK == PHASE_QUARANTINED {
                    return Err(ExecutionUserAccessErrorV1::Quarantined);
                }
                let generation = entry.generation.load(Ordering::Acquire);
                return (generation != 0)
                    .then_some((
                        ExecutionUserAccessRootIdentityV1 {
                            slot,
                            root,
                            address_space_incarnation,
                            gate_generation: generation,
                        },
                        false,
                    ))
                    .ok_or(ExecutionUserAccessErrorV1::StaleRootGeneration);
            }
        }
        for (slot, entry) in self.roots.iter().enumerate() {
            if entry.root.load(Ordering::Acquire) == 0
                && entry.address_space_incarnation.load(Ordering::Acquire) == 0
                && entry.cohort_full_pid.load(Ordering::Acquire) == 0
                && entry.cohort_root_generation.load(Ordering::Acquire) == 0
                && entry.control.load(Ordering::Acquire) == PHASE_OPEN
                && entry.writer_nonce.load(Ordering::Acquire) == 0
                && entry.writer_pid.load(Ordering::Acquire) == 0
                && entry.writer_address_revision.load(Ordering::Acquire) == 0
                && entry.writer_core.load(Ordering::Acquire) == 0
                && entry.writer_topology_generation.load(Ordering::Acquire) == 0
            {
                let generation = entry.generation.load(Ordering::Acquire);
                if generation == 0 {
                    return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
                }
                entry
                    .address_space_incarnation
                    .store(address_space_incarnation, Ordering::Relaxed);
                entry
                    .cohort_full_pid
                    .store(cohort_full_pid, Ordering::Relaxed);
                entry
                    .cohort_root_generation
                    .store(cohort_root_generation, Ordering::Relaxed);
                entry.root.store(root, Ordering::Release);
                return Ok((
                    ExecutionUserAccessRootIdentityV1 {
                        slot,
                        root,
                        address_space_incarnation,
                        gate_generation: generation,
                    },
                    true,
                ));
            }
        }
        Err(ExecutionUserAccessErrorV1::Capacity)
    }

    fn root_cohort_binding(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
    ) -> Result<Option<(u32, u64)>, ExecutionUserAccessErrorV1> {
        let entry = self.root_slot_exact(identity)?;
        let full_pid = entry.cohort_full_pid.load(Ordering::Acquire);
        let root_generation = entry.cohort_root_generation.load(Ordering::Acquire);
        match (full_pid, root_generation) {
            (0, 0) => Ok(None),
            (0, _) | (_, 0) => Err(ExecutionUserAccessErrorV1::RegistryBusy),
            binding => Ok(Some(binding)),
        }
    }

    /// Scalar observation only: access-gate epochs may advance while the same
    /// root incarnation remains live. The result grants no reader or return
    /// custody; the subsequent exact acquisition still owns its own CAS.
    fn observe_root_admission(
        &self,
        requested: ExecutionUserAccessRootIdentityV1,
    ) -> Result<(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>), ExecutionUserAccessErrorV1>
    {
        if requested.root == 0
            || requested.address_space_incarnation == 0
            || requested.gate_generation == 0
        {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        loop {
            let entry = self
                .roots
                .get(requested.slot)
                .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)?;
            if entry.root.load(Ordering::Acquire) != requested.root {
                return Err(ExecutionUserAccessErrorV1::UnknownRoot);
            }
            if entry.address_space_incarnation.load(Ordering::Acquire)
                != requested.address_space_incarnation
            {
                return Err(ExecutionUserAccessErrorV1::IncarnationMismatch);
            }
            let generation = entry.generation.load(Ordering::Acquire);
            if generation == 0 || generation < requested.gate_generation {
                return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
            }
            let current = ExecutionUserAccessRootIdentityV1 {
                gate_generation: generation,
                ..requested
            };
            let binding = match self.root_cohort_binding(current) {
                Err(ExecutionUserAccessErrorV1::StaleRootGeneration) => continue,
                result => result?,
            };
            match self.root_slot_exact(current) {
                Err(ExecutionUserAccessErrorV1::StaleRootGeneration) => continue,
                result => result?,
            };
            if entry.cohort_full_pid.load(Ordering::Acquire) != binding.map_or(0, |value| value.0)
                || entry.cohort_root_generation.load(Ordering::Acquire)
                    != binding.map_or(0, |value| value.1)
            {
                continue;
            }
            return Ok((current, binding));
        }
    }

    fn held_claim_is_current(
        &self,
        root_slot: usize,
        identity: ExecutionUserAccessClaimIdentityV1,
        kind: u64,
    ) -> bool {
        let Some(root) = self.roots.get(root_slot) else {
            return false;
        };
        let Some(claim) = self.core_claims.get(identity.core) else {
            return false;
        };
        let control = root.control.load(Ordering::Acquire);
        identity.full_pid != 0
            && identity.address_revision != 0
            && identity.gate_generation != 0
            && identity.claim_nonce != 0
            && identity.claim_nonce <= CLAIM_NONCE_MASK
            && identity.topology_generation != 0
            && root.root.load(Ordering::Acquire) == identity.root
            && root.address_space_incarnation.load(Ordering::Acquire)
                == identity.address_space_incarnation
            && identity.gate_generation <= root.generation.load(Ordering::Acquire)
            && matches!(control & PHASE_MASK, PHASE_OPEN | PHASE_CLOSING)
            && control & READER_MASK != 0
            && claim.claim_status.load(Ordering::Acquire) == (kind | identity.claim_nonce)
            && claim.full_pid.load(Ordering::Acquire) == identity.full_pid
            && claim.root.load(Ordering::Acquire) == identity.root
            && claim.address_space_incarnation.load(Ordering::Acquire)
                == identity.address_space_incarnation
            && claim.address_revision.load(Ordering::Acquire) == identity.address_revision
            && claim.gate_generation.load(Ordering::Acquire) == identity.gate_generation
            && claim.topology_generation.load(Ordering::Acquire) == identity.topology_generation
    }

    fn held_claim_admission_with<Admission>(
        &self,
        root_slot: usize,
        identity: ExecutionUserAccessClaimIdentityV1,
        kind: u64,
        admission: Admission,
    ) -> Result<bool, ExecutionUserAccessErrorV1>
    where
        Admission: FnOnce(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        if !self.held_claim_is_current(root_slot, identity, kind) {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        let requested = ExecutionUserAccessRootIdentityV1 {
            slot: root_slot,
            root: identity.root,
            address_space_incarnation: identity.address_space_incarnation,
            gate_generation: identity.gate_generation,
        };
        let (current, binding) = self.observe_root_admission(requested)?;
        let admitted = admission(current, binding);
        if !self.held_claim_is_current(root_slot, identity, kind) {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        Ok(admitted)
    }

    fn try_acquire_reader_with_admission<Admission>(
        &self,
        mut root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        mut admission: Admission,
    ) -> Result<ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        Admission: FnMut(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        loop {
            let (current, binding) = self.observe_root_admission(root_identity)?;
            if !admission(current, binding) {
                return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
            }
            root_identity = current;
            let owner = match self.try_acquire_reader(
                root_identity,
                full_pid,
                address_revision,
                core,
                online_core_mask,
                topology_generation,
            ) {
                Err(ExecutionUserAccessErrorV1::StaleRootGeneration) => continue,
                result => result?,
            };
            let rejection = match owner.admission_is_current_with(&mut admission) {
                Ok(true) => return Ok(owner),
                Ok(false) => ExecutionUserAccessErrorV1::InvalidIdentity,
                Err(error) => error,
            };
            if let Err((_error, owner)) = owner.release_on_core(core) {
                core::mem::forget(owner);
                quarantine_and_fail_stop(&self.roots[root_identity.slot]);
            }
            return Err(rejection);
        }
    }

    /// For callers that hold no resource needed by a writer's completion.
    /// GateClosed is not retry authority: the failed reader has returned its
    /// core slot, and a complete exact-writer observation must explain it.
    /// Pending alone never blocks a kernel reader. Every new attempt obtains
    /// a new real reader and repeats admission; a writer witness grants none.
    fn acquire_reader_after_exact_writer<Admission, Wait>(
        &self,
        mut root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        mut admission: Admission,
        mut wait: Wait,
    ) -> Result<ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        Admission: FnMut(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
        Wait: FnMut(),
    {
        loop {
            match self.try_acquire_reader_with_admission(
                root_identity,
                full_pid,
                address_revision,
                core,
                online_core_mask,
                topology_generation,
                &mut admission,
            ) {
                Ok(owner) => return Ok(owner),
                Err(ExecutionUserAccessErrorV1::GateClosed) => {}
                Err(error) => return Err(error),
            }
            match self.observe_return_admission_gate(root_identity)? {
                ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(refreshed) => {
                    root_identity = refreshed;
                }
                ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => {
                    if writer.writer.core == core {
                        return Err(ExecutionUserAccessErrorV1::CoreSlotBusy);
                    }
                    loop {
                        match writer.poll_exact_open()? {
                            ExecutionUserReturnAdmissionDeferredPollV1::WriterActive => wait(),
                            ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                                refreshed_root,
                            } => {
                                root_identity = refreshed_root;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    fn try_reserve_return_with_admission<Admission>(
        &self,
        requested: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        mut admission: Admission,
    ) -> Result<ExecutionUserReturnAdmissionAttemptV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        Admission: FnMut(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        let (current, binding) = self.observe_root_admission(requested)?;
        if !admission(current, binding) {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        match self.try_reserve_return_admission(
            current,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
        )? {
            ExecutionUserReturnAdmissionAttemptV1::Ready(owner) => {
                if !owner.admission_is_current_with(&mut admission)? {
                    return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
                }
                Ok(ExecutionUserReturnAdmissionAttemptV1::Ready(owner))
            }
            deferred => Ok(deferred),
        }
    }

    fn active_return_nonce_with_admission<Admission>(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
        core: usize,
        admission: Admission,
    ) -> Result<Option<u64>, ExecutionUserAccessErrorV1>
    where
        Admission: FnOnce(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        let Some(nonce) = self.active_return_nonce_exact(
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            core,
        ) else {
            return Ok(None);
        };
        let (root_slot, _) = self.root_slot_for_value(root, address_space_incarnation)?;
        let claim = &self.core_claims[core];
        let identity = ExecutionUserAccessClaimIdentityV1 {
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            gate_generation: claim.gate_generation.load(Ordering::Acquire),
            claim_nonce: nonce,
            core,
            topology_generation: claim.topology_generation.load(Ordering::Acquire),
        };
        Ok(self
            .held_claim_admission_with(root_slot, identity, CLAIM_ACTIVE_EL0, admission)?
            .then_some(nonce))
    }

    fn retain_cohort_registration_exact(
        &self,
        registered: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        root_generation: u64,
    ) -> Result<ExecutionUserAccessCohortRegistrationV1, ExecutionUserAccessErrorV1> {
        if full_pid == 0 || root_generation == 0 {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        if self.root_cohort_binding(registered)? != Some((full_pid, root_generation)) {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        Ok(ExecutionUserAccessCohortRegistrationV1 {
            registered,
            full_pid,
            root_generation,
        })
    }

    fn observe_cohort_registration_exact(
        &self,
        registration: ExecutionUserAccessCohortRegistrationV1,
    ) -> Result<ExecutionUserAccessRootIdentityV1, ExecutionUserAccessErrorV1> {
        let original = registration.registered;
        if original.root == 0
            || original.address_space_incarnation == 0
            || original.gate_generation == 0
            || registration.full_pid == 0
            || registration.root_generation == 0
        {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        let entry = self
            .roots
            .get(original.slot)
            .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)?;
        let gate_generation = entry.generation.load(Ordering::Acquire);
        if gate_generation < original.gate_generation {
            return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
        }
        let current = ExecutionUserAccessRootIdentityV1 {
            gate_generation,
            ..original
        };
        // Strict epoch validation remains canonical for all operational
        // claims. Only this retained registration may observe a later epoch,
        // while slot, root, incarnation and cohort all remain unchanged.
        if self.root_cohort_binding(current)?
            != Some((registration.full_pid, registration.root_generation))
        {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        self.root_slot_exact(current)?;
        Ok(current)
    }

    /// Retirement after the registration's selector closed. No admission can
    /// start a claim on this root any more, so the only owners that can still
    /// refuse are finite and take no lock: a peer's registry scan and a peer
    /// core's Preparing claim. `wait` spins through those two; every other
    /// refusal (an exact claim or writer on this root, quarantine, identity
    /// loss) is returned unchanged.
    fn unregister_cohort_registration_exact(
        &self,
        registration: ExecutionUserAccessCohortRegistrationV1,
        mut wait: impl FnMut(),
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        let _registry_guard =
            RootRegistryGuardV1::acquire_waiting(&self.root_registry_guard, &mut wait);
        let current = self.observe_cohort_registration_exact(registration)?;
        self.unregister_root_guarded_with(current, |claim| {
            settled_claim_blocks_unregister(claim, current, &mut wait)
        })
    }

    /// Infallible rollback of a root its creator is abandoning: the same two
    /// finite peer owners are waited for, nothing else.
    fn unregister_abandoned_root(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
        mut wait: impl FnMut(),
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        let _registry_guard =
            RootRegistryGuardV1::acquire_waiting(&self.root_registry_guard, &mut wait);
        self.unregister_root_guarded_with(identity, |claim| {
            settled_claim_blocks_unregister(claim, identity, &mut wait)
        })
    }

    /// Read once after a refused infallible unregister, as stop-record data
    /// only: the root's control and writer nonce words, and a mask of the
    /// scanned claim slots (core claims, then batch members) that the
    /// conservative predicate counts as blocking.
    fn unregister_refusal_observation(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
    ) -> (u64, u64, u64) {
        let Some(entry) = self.roots.get(identity.slot) else {
            return (0, 0, 0);
        };
        let blocking = self
            .core_claims
            .iter()
            .chain(self.writer_batch_members.iter().flatten())
            .enumerate()
            .filter(|(_, claim)| claim_blocks_unregister(claim, identity))
            .fold(0u64, |mask, (index, _)| {
                mask | 1u64.checked_shl(index as u32).unwrap_or(0)
            });
        (
            entry.control.load(Ordering::Acquire),
            entry.writer_nonce.load(Ordering::Acquire),
            blocking,
        )
    }

    fn observe_root(
        &self,
        root: u64,
        address_space_incarnation: u64,
    ) -> Result<ExecutionUserAccessRootIdentityV1, ExecutionUserAccessErrorV1> {
        let (slot, entry) = self.root_slot_for_value(root, address_space_incarnation)?;
        let generation = entry.generation.load(Ordering::Acquire);
        if generation == 0 {
            return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
        }
        if entry.control.load(Ordering::Acquire) & PHASE_MASK == PHASE_QUARANTINED {
            return Err(ExecutionUserAccessErrorV1::Quarantined);
        }
        Ok(ExecutionUserAccessRootIdentityV1 {
            slot,
            root,
            address_space_incarnation,
            gate_generation: generation,
        })
    }

    fn unregister_root(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        let _registry_guard = RootRegistryGuardV1::try_acquire(&self.root_registry_guard)?;
        self.unregister_root_guarded(identity)
    }

    fn unregister_root_guarded(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        self.unregister_root_guarded_with(identity, |claim| {
            claim_blocks_unregister(claim, identity)
        })
    }

    fn unregister_root_guarded_with(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
        claim_blocks: impl FnMut(&ExecutionUserAccessCoreClaimSlotV1) -> bool,
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        let entry = self.root_slot_exact(identity)?;
        entry
            .control
            .compare_exchange(
                PHASE_OPEN,
                PHASE_CLOSING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|observed| {
                if observed & PHASE_MASK == PHASE_QUARANTINED {
                    ExecutionUserAccessErrorV1::Quarantined
                } else {
                    ExecutionUserAccessErrorV1::GateClosed
                }
            })?;
        let busy = entry.writer_nonce.load(Ordering::Acquire) != 0
            || entry.writer_pid.load(Ordering::Acquire) != 0
            || entry.writer_address_revision.load(Ordering::Acquire) != 0
            || entry.writer_core.load(Ordering::Acquire) != 0
            || entry.writer_topology_generation.load(Ordering::Acquire) != 0
            || self
                .core_claims
                .iter()
                .chain(self.writer_batch_members.iter().flatten())
                .any(claim_blocks);
        if busy {
            entry.control.store(PHASE_OPEN, Ordering::Release);
            return Err(ExecutionUserAccessErrorV1::GateClosed);
        }
        let Some(next_generation) = identity.gate_generation.checked_add(1) else {
            entry.control.store(PHASE_OPEN, Ordering::Release);
            return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
        };
        entry.generation.store(next_generation, Ordering::Release);
        entry.clear_registration();
        entry.control.store(PHASE_OPEN, Ordering::Release);
        Ok(())
    }

    fn try_acquire_reader(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) -> Result<ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        self.try_acquire_reader_with_initial_hook(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            || {},
        )
    }

    fn try_acquire_reader_with_initial_hook<AfterInitialRoot>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        after_initial_root: AfterInitialRoot,
    ) -> Result<ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        AfterInitialRoot: FnOnce(),
    {
        self.try_acquire_reader_with_purpose(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            false,
            after_initial_root,
        )
    }

    fn try_acquire_reader_with_purpose<AfterInitialRoot>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        returning_to_el0: bool,
        after_initial_root: AfterInitialRoot,
    ) -> Result<ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        AfterInitialRoot: FnOnce(),
    {
        validate_request::<CORES>(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
        )?;
        let root_slot = self.root_slot_exact(root_identity)?;
        after_initial_root();
        #[cfg(not(test))]
        let _irq = AccessIrqGuard::mask();
        let core_slot = &self.core_claims[core];
        core_slot
            .claim_status
            .compare_exchange(
                CLAIM_SLOT_EMPTY,
                CLAIM_SLOT_PREPARING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ExecutionUserAccessErrorV1::CoreSlotBusy)?;
        let claim_nonce = match allocate_nonwrapping_nonce(&root_slot.next_nonce) {
            Ok(nonce) => nonce,
            Err(error) => {
                clear_prepared_claim_exact(root_slot, core_slot);
                return Err(error);
            }
        };
        core_slot.initialize_preparing_identity(
            full_pid,
            root_identity.root,
            root_identity.address_space_incarnation,
            address_revision,
            root_identity.gate_generation,
            topology_generation,
        );
        loop {
            let observed = root_slot.control.load(Ordering::Acquire);
            match observed & PHASE_MASK {
                PHASE_OPEN => {}
                PHASE_QUARANTINED => {
                    clear_prepared_claim_exact(root_slot, core_slot);
                    return Err(ExecutionUserAccessErrorV1::Quarantined);
                }
                _ => {
                    clear_prepared_claim_exact(root_slot, core_slot);
                    return Err(ExecutionUserAccessErrorV1::GateClosed);
                }
            }
            if returning_to_el0 && observed & RETURN_BARRIER != 0 {
                clear_prepared_claim_exact(root_slot, core_slot);
                return Err(ExecutionUserAccessErrorV1::GateClosed);
            }
            if observed & READER_MASK == READER_MASK {
                clear_prepared_claim_exact(root_slot, core_slot);
                return Err(ExecutionUserAccessErrorV1::Capacity);
            }
            if root_slot
                .control
                .compare_exchange_weak(observed, observed + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        if root_slot.generation.load(Ordering::Acquire) != root_identity.gate_generation
            || root_slot.root.load(Ordering::Acquire) != root_identity.root
            || root_slot.address_space_incarnation.load(Ordering::Acquire)
                != root_identity.address_space_incarnation
        {
            if decrement_reader_exact(root_slot).is_err() {
                quarantine_and_fail_stop(root_slot);
            }
            clear_prepared_claim_exact(root_slot, core_slot);
            return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
        }
        core_slot
            .claim_status
            .store(CLAIM_READER | claim_nonce, Ordering::Release);
        Ok(ExecutionUserAccessReaderOwnerV1 {
            core: self,
            root_slot: root_identity.slot,
            identity: ExecutionUserAccessClaimIdentityV1 {
                full_pid,
                root: root_identity.root,
                address_space_incarnation: root_identity.address_space_incarnation,
                address_revision,
                gate_generation: root_identity.gate_generation,
                claim_nonce,
                core,
                topology_generation,
            },
            armed: true,
            _not_send_sync: PhantomData,
        })
    }

    /// Reserve the root reader before an architecture dispatch frontier.
    /// The returned owner is reversible until it is published as the exact
    /// per-core `ActiveEL0` claim; no copied scalar can perform that publish.
    fn try_reserve_return(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) -> Result<
        ExecutionUserAccessReturnReservationOwnerV1<'_, ROOTS, CORES>,
        ExecutionUserAccessErrorV1,
    > {
        self.try_reserve_return_with_hooks(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            || {},
            || {},
        )
    }

    fn try_reserve_return_with_hooks<BeforeReader, AfterReader>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        before_reader: BeforeReader,
        after_reader: AfterReader,
    ) -> Result<
        ExecutionUserAccessReturnReservationOwnerV1<'_, ROOTS, CORES>,
        ExecutionUserAccessErrorV1,
    >
    where
        BeforeReader: FnOnce(),
        AfterReader: FnOnce(),
    {
        let mut reader = self.try_acquire_reader_with_purpose(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            true,
            before_reader,
        )?;
        // The reader-count CAS is the reservation linearization point. A
        // barrier published after it must drain this real count; it cannot
        // revoke it or permit a second reservation on the same core.
        after_reader();
        let claim = &self.core_claims[core];
        let reader_status = CLAIM_READER | reader.identity.claim_nonce;
        if claim
            .claim_status
            .compare_exchange(
                reader_status,
                CLAIM_RETURN_RESERVED | reader.identity.claim_nonce,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            quarantine_core_claim_exact(
                &self.roots[root_identity.slot],
                claim,
                reader_status,
                reader.identity.claim_nonce,
            );
            core::mem::forget(reader);
            quarantine_and_fail_stop(&self.roots[root_identity.slot]);
        }
        reader.armed = false;
        Ok(ExecutionUserAccessReturnReservationOwnerV1 {
            core: self,
            root_slot: reader.root_slot,
            identity: reader.identity,
            armed: true,
            _not_send_sync: PhantomData,
        })
    }

    fn try_reserve_return_admission(
        &self,
        mut root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) -> Result<ExecutionUserReturnAdmissionAttemptV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        loop {
            match self.try_reserve_return(
                root_identity,
                full_pid,
                address_revision,
                core,
                online_core_mask,
                topology_generation,
            ) {
                Ok(owner) => return Ok(ExecutionUserReturnAdmissionAttemptV1::Ready(owner)),
                Err(
                    ExecutionUserAccessErrorV1::GateClosed
                    | ExecutionUserAccessErrorV1::StaleRootGeneration,
                ) => match self.observe_return_admission_gate(root_identity)? {
                    ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(refreshed) => {
                        root_identity = refreshed;
                    }
                    ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => {
                        return Ok(
                            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                                writer,
                            },
                        );
                    }
                },
                Err(error) => return Err(error),
            }
        }
    }

    fn observe_return_admission_gate(
        &self,
        requested: ExecutionUserAccessRootIdentityV1,
    ) -> Result<
        ExecutionUserReturnAdmissionGateObservationV1<'_, ROOTS, CORES>,
        ExecutionUserAccessErrorV1,
    > {
        loop {
            let root_slot = self
                .roots
                .get(requested.slot)
                .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)?;
            if root_slot.root.load(Ordering::Acquire) != requested.root {
                return Err(ExecutionUserAccessErrorV1::UnknownRoot);
            }
            if root_slot.address_space_incarnation.load(Ordering::Acquire)
                != requested.address_space_incarnation
            {
                return Err(ExecutionUserAccessErrorV1::IncarnationMismatch);
            }
            let control = root_slot.control.load(Ordering::Acquire);
            let generation = root_slot.generation.load(Ordering::Acquire);
            if generation == 0 || generation < requested.gate_generation {
                return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
            }
            match control & PHASE_MASK {
                PHASE_QUARANTINED => return Err(ExecutionUserAccessErrorV1::Quarantined),
                PHASE_OPEN if control & RETURN_BARRIER == 0 => {
                    if root_slot.root.load(Ordering::Acquire) != requested.root
                        || root_slot.address_space_incarnation.load(Ordering::Acquire)
                            != requested.address_space_incarnation
                        || root_slot.generation.load(Ordering::Acquire) != generation
                        || root_slot.control.load(Ordering::Acquire) & (PHASE_MASK | RETURN_BARRIER)
                            != PHASE_OPEN
                    {
                        core::hint::spin_loop();
                        continue;
                    }
                    return Ok(ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(
                        ExecutionUserAccessRootIdentityV1 {
                            slot: requested.slot,
                            root: requested.root,
                            address_space_incarnation: requested.address_space_incarnation,
                            gate_generation: generation,
                        },
                    ));
                }
                PHASE_OPEN | PHASE_CLOSING | PHASE_EXCLUSIVE => {}
                _ => return Err(ExecutionUserAccessErrorV1::ExactOwnerLost),
            }

            let writer = match self.stable_writer_observation_exact(
                root_slot,
                requested.root,
                requested.address_space_incarnation,
                control,
                generation,
            ) {
                ExecutionUserAccessStableWriterObservationV1::Stable(writer) => writer,
                ExecutionUserAccessStableWriterObservationV1::Unstable => {
                    core::hint::spin_loop();
                    continue;
                }
                ExecutionUserAccessStableWriterObservationV1::Missing
                | ExecutionUserAccessStableWriterObservationV1::Mismatch => {
                    return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
                }
            };
            let expected_open_generation = writer
                .identity
                .gate_generation
                .checked_add(1)
                .ok_or(ExecutionUserAccessErrorV1::GenerationExhausted)?;
            if generation != writer.identity.gate_generation
                && generation != expected_open_generation
            {
                return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
            }
            if writer.identity.gate_generation > requested.gate_generation {
                // One or more nonwrapping generations may have completed
                // while this return retained an older root identity. Surface
                // the current generation first so admission classifies the
                // current writer on a fresh exact-root attempt.
                return Ok(ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(
                    ExecutionUserAccessRootIdentityV1 {
                        slot: requested.slot,
                        root: requested.root,
                        address_space_incarnation: requested.address_space_incarnation,
                        gate_generation: generation,
                    },
                ));
            }
            if writer.identity.gate_generation < requested.gate_generation
                && generation != requested.gate_generation
            {
                return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
            }
            return Ok(ExecutionUserReturnAdmissionGateObservationV1::WriterActive(
                ExecutionUserReturnAdmissionDeferredV1 {
                    core: self,
                    root_slot: requested.slot,
                    root: requested.root,
                    address_space_incarnation: requested.address_space_incarnation,
                    writer: writer.identity,
                    expected_open_generation,
                    _not_send_sync: PhantomData,
                },
            ));
        }
    }

    fn stable_writer_observation_exact(
        &self,
        root_slot: &ExecutionUserAccessRootSlotV1,
        root: u64,
        address_space_incarnation: u64,
        control: u64,
        generation: u64,
    ) -> ExecutionUserAccessStableWriterObservationV1 {
        self.stable_writer_observation_exact_with_hooks(
            root_slot,
            root,
            address_space_incarnation,
            control,
            generation,
            || {},
            || {},
        )
    }

    fn stable_writer_observation_exact_with_hooks<AfterCandidate, AfterMetadata>(
        &self,
        root_slot: &ExecutionUserAccessRootSlotV1,
        root: u64,
        address_space_incarnation: u64,
        control: u64,
        generation: u64,
        after_candidate: AfterCandidate,
        after_metadata: AfterMetadata,
    ) -> ExecutionUserAccessStableWriterObservationV1
    where
        AfterCandidate: FnOnce(),
        AfterMetadata: FnOnce(),
    {
        let writer_nonce = root_slot.writer_nonce.load(Ordering::Acquire);
        let snapshot = if writer_nonce == 0 {
            ExecutionUserAccessWriterSnapshotObservationV1::Missing
        } else {
            self.writer_snapshot_exact_with_hook(
                root,
                address_space_incarnation,
                writer_nonce,
                after_candidate,
            )
        };
        let metadata = writer_metadata_snapshot(root_slot);
        after_metadata();
        let root_capture_is_current = || {
            root_slot.root.load(Ordering::Acquire) == root
                && root_slot.address_space_incarnation.load(Ordering::Acquire)
                    == address_space_incarnation
                && root_slot.control.load(Ordering::Acquire) == control
                && root_slot.generation.load(Ordering::Acquire) == generation
                && root_slot.writer_nonce.load(Ordering::Acquire) == writer_nonce
        };
        if !root_capture_is_current() {
            return ExecutionUserAccessStableWriterObservationV1::Unstable;
        }
        let observation = match snapshot {
            ExecutionUserAccessWriterSnapshotObservationV1::Stable(writer) => {
                if !self.writer_snapshot_is_current(writer) {
                    return ExecutionUserAccessStableWriterObservationV1::Unstable;
                }
                ExecutionUserAccessStableWriterObservationV1::Stable(writer)
            }
            ExecutionUserAccessWriterSnapshotObservationV1::Unstable => {
                ExecutionUserAccessStableWriterObservationV1::Unstable
            }
            ExecutionUserAccessWriterSnapshotObservationV1::Missing => {
                ExecutionUserAccessStableWriterObservationV1::Missing
            }
            ExecutionUserAccessWriterSnapshotObservationV1::Mismatch { first, second } => {
                if !self.writer_snapshot_is_current(first)
                    || second.is_some_and(|snapshot| !self.writer_snapshot_is_current(snapshot))
                {
                    ExecutionUserAccessStableWriterObservationV1::Unstable
                } else {
                    ExecutionUserAccessStableWriterObservationV1::Mismatch
                }
            }
        };
        if writer_metadata_snapshot(root_slot) != metadata || !root_capture_is_current() {
            return ExecutionUserAccessStableWriterObservationV1::Unstable;
        }
        if let ExecutionUserAccessStableWriterObservationV1::Stable(writer) = observation {
            if control & PHASE_MASK == PHASE_EXCLUSIVE
                && metadata
                    != (ExecutionUserAccessWriterMetadataV1 {
                        full_pid: writer.identity.full_pid,
                        address_revision: writer.identity.address_revision,
                        core: writer.identity.core as u64,
                        topology_generation: writer.identity.topology_generation,
                    })
            {
                return ExecutionUserAccessStableWriterObservationV1::Mismatch;
            }
        }
        observation
    }

    fn writer_snapshot_exact_with_hook<AfterCandidate>(
        &self,
        root: u64,
        address_space_incarnation: u64,
        writer_nonce: u64,
        after_candidate: AfterCandidate,
    ) -> ExecutionUserAccessWriterSnapshotObservationV1
    where
        AfterCandidate: FnOnce(),
    {
        let mut found = None;
        let mut after_candidate = Some(after_candidate);
        let scalar = self
            .core_claims
            .iter()
            .enumerate()
            .map(|(core, claim)| (core, None, claim));
        let members = self
            .writer_batch_members
            .iter()
            .enumerate()
            .flat_map(|(core, slots)| {
                slots
                    .iter()
                    .enumerate()
                    .map(move |(index, claim)| (core, Some(index), claim))
            });
        for (core, member, claim) in scalar.chain(members) {
            let batch_nonce = self.core_claims[core].batch_nonce.load(Ordering::Acquire);
            if (member.is_none() && batch_nonce != 0) || (member.is_some() && batch_nonce == 0) {
                continue;
            }
            let claim_status = claim.claim_status.load(Ordering::Acquire);
            if claim_status & CLAIM_NONCE_MASK != writer_nonce
                || !matches!(
                    claim_status & CLAIM_KIND_MASK,
                    CLAIM_WRITER | CLAIM_RELEASING
                )
            {
                continue;
            }
            let identity = ExecutionUserAccessClaimIdentityV1 {
                full_pid: claim.full_pid.load(Ordering::Acquire),
                root: claim.root.load(Ordering::Acquire),
                address_space_incarnation: claim.address_space_incarnation.load(Ordering::Acquire),
                address_revision: claim.address_revision.load(Ordering::Acquire),
                gate_generation: claim.gate_generation.load(Ordering::Acquire),
                claim_nonce: writer_nonce,
                core,
                topology_generation: claim.topology_generation.load(Ordering::Acquire),
            };
            let snapshot = ExecutionUserAccessWriterSnapshotV1 {
                member,
                batch_nonce,
                identity,
                claim_status,
            };
            if let Some(after_candidate) = after_candidate.take() {
                after_candidate();
            }
            if !self.writer_snapshot_is_current(snapshot) {
                return ExecutionUserAccessWriterSnapshotObservationV1::Unstable;
            }
            // Claim nonces are root-scoped, so another root may legitimately
            // own the same numeric nonce on a different core.
            if identity.root != root
                || identity.address_space_incarnation != address_space_incarnation
            {
                continue;
            }
            if identity.full_pid == 0
                || identity.address_revision == 0
                || identity.gate_generation == 0
                || identity.topology_generation == 0
            {
                return ExecutionUserAccessWriterSnapshotObservationV1::Mismatch {
                    first: snapshot,
                    second: None,
                };
            }
            if let Some(previous) = found.replace(snapshot) {
                return ExecutionUserAccessWriterSnapshotObservationV1::Mismatch {
                    first: previous,
                    second: Some(snapshot),
                };
            }
        }
        found.map_or(
            ExecutionUserAccessWriterSnapshotObservationV1::Missing,
            ExecutionUserAccessWriterSnapshotObservationV1::Stable,
        )
    }

    fn batch_cpu_claim_is_current(&self, core: usize, nonce: u64) -> bool {
        let cpu = &self.core_claims[core];
        let first = &self.writer_batch_members[core][0];
        let status = cpu.claim_status.load(Ordering::Acquire);
        nonce != 0
            && cpu.batch_nonce.load(Ordering::Acquire) == nonce
            && status & CLAIM_NONCE_MASK == nonce
            && matches!(status & CLAIM_KIND_MASK, CLAIM_WRITER | CLAIM_RELEASING)
            && cpu.full_pid.load(Ordering::Acquire) == first.full_pid.load(Ordering::Acquire)
            && cpu.root.load(Ordering::Acquire) == first.root.load(Ordering::Acquire)
            && cpu.address_space_incarnation.load(Ordering::Acquire)
                == first.address_space_incarnation.load(Ordering::Acquire)
            && cpu.address_revision.load(Ordering::Acquire)
                == first.address_revision.load(Ordering::Acquire)
            && cpu.gate_generation.load(Ordering::Acquire)
                == first.gate_generation.load(Ordering::Acquire)
            && cpu.topology_generation.load(Ordering::Acquire)
                == first.topology_generation.load(Ordering::Acquire)
    }

    fn writer_snapshot_is_current(&self, snapshot: ExecutionUserAccessWriterSnapshotV1) -> bool {
        let core = snapshot.identity.core;
        if core >= CORES || snapshot.member.is_some_and(|index| index >= 2) {
            return false;
        }
        let current_batch = self.core_claims[core].batch_nonce.load(Ordering::Acquire);
        if current_batch != snapshot.batch_nonce
            || (snapshot.member.is_none() && current_batch != 0)
        {
            return false;
        }
        if snapshot.member.is_some() && !self.batch_cpu_claim_is_current(core, current_batch) {
            return false;
        }
        let claim = self.writer_claim_slot(core, snapshot.member);
        {
            claim.claim_status.load(Ordering::Acquire) == snapshot.claim_status
                && claim.full_pid.load(Ordering::Acquire) == snapshot.identity.full_pid
                && claim.root.load(Ordering::Acquire) == snapshot.identity.root
                && claim.address_space_incarnation.load(Ordering::Acquire)
                    == snapshot.identity.address_space_incarnation
                && claim.address_revision.load(Ordering::Acquire)
                    == snapshot.identity.address_revision
                && claim.gate_generation.load(Ordering::Acquire)
                    == snapshot.identity.gate_generation
                && claim.topology_generation.load(Ordering::Acquire)
                    == snapshot.identity.topology_generation
        }
    }

    #[cfg(test)]
    fn active_return_matches_exact(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
        core: usize,
    ) -> bool {
        self.active_return_nonce_exact(
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            core,
        )
        .is_some()
    }

    fn active_return_nonce_exact(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
        core: usize,
    ) -> Option<u64> {
        let Some(claim) = self.core_claims.get(core) else {
            return None;
        };
        let status = claim.claim_status.load(Ordering::Acquire);
        let nonce = status & CLAIM_NONCE_MASK;
        let claim_generation = claim.gate_generation.load(Ordering::Acquire);
        (status & CLAIM_KIND_MASK == CLAIM_ACTIVE_EL0
            && status & CLAIM_NONCE_MASK != 0
            && claim.full_pid.load(Ordering::Acquire) == full_pid
            && claim.root.load(Ordering::Acquire) == root
            && claim.address_space_incarnation.load(Ordering::Acquire) == address_space_incarnation
            && claim.address_revision.load(Ordering::Acquire) == address_revision
            && claim_generation != 0
            && claim.topology_generation.load(Ordering::Acquire) != 0
            && self
                .root_slot_for_value(root, address_space_incarnation)
                .is_ok_and(|(_, root_slot)| {
                    // A failed non-waiting writer close refreshes acquisition
                    // generation while existing readers retain exact return
                    // custody. A future-generation claim is impossible, and
                    // the live reader prevents unregister/slot reuse for this
                    // exact root incarnation.
                    claim_generation <= root_slot.generation.load(Ordering::Acquire)
                        && root_slot.control.load(Ordering::Acquire) & READER_MASK != 0
                }))
        .then_some(nonce)
    }

    fn release_active_return_on_entry(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
        core: usize,
        claim_nonce: u64,
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        if claim_nonce == 0
            || self.active_return_nonce_exact(
                full_pid,
                root,
                address_space_incarnation,
                address_revision,
                core,
            ) != Some(claim_nonce)
        {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        let (_, root_slot) = self.root_slot_for_value(root, address_space_incarnation)?;
        let core_slot = &self.core_claims[core];
        core_slot
            .claim_status
            .compare_exchange(
                CLAIM_ACTIVE_EL0 | claim_nonce,
                CLAIM_RELEASING | claim_nonce,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| {
                quarantine_root(root_slot);
                ExecutionUserAccessErrorV1::ExactOwnerLost
            })?;
        decrement_reader_exact(root_slot)?;
        finish_releasing_core_store_only(root_slot, core_slot, claim_nonce);
        Ok(())
    }

    /// One synchronous, non-waiting writer attempt. No Closing owner escapes.
    fn try_acquire_writer(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) -> Result<ExecutionUserAccessWriterAttemptV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        self.try_acquire_writer_with_initial_hook(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            || {},
        )
    }

    fn try_acquire_writer_with_initial_hook<AfterInitialRoot>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        after_initial_root: AfterInitialRoot,
    ) -> Result<ExecutionUserAccessWriterAttemptV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        AfterInitialRoot: FnOnce(),
    {
        let writer_nonce = self.prepare_writer_core_claim_with_initial_hook(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            after_initial_root,
        )?;
        self.acquire_prepared_writer_root(
            root_identity,
            full_pid,
            address_revision,
            core,
            topology_generation,
            writer_nonce,
            None,
        )
    }

    fn prepare_writer_core_claim_with_initial_hook<AfterInitialRoot>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        after_initial_root: AfterInitialRoot,
    ) -> Result<u64, ExecutionUserAccessErrorV1>
    where
        AfterInitialRoot: FnOnce(),
    {
        validate_request::<CORES>(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
        )?;
        if root_identity.gate_generation == u64::MAX {
            return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
        }
        let root_slot = self.root_slot_exact(root_identity)?;
        after_initial_root();
        #[cfg(not(test))]
        let _irq = AccessIrqGuard::mask();
        let core_slot = &self.core_claims[core];
        core_slot
            .claim_status
            .compare_exchange(
                CLAIM_SLOT_EMPTY,
                CLAIM_SLOT_PREPARING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|status| match status & CLAIM_KIND_MASK {
                CLAIM_QUARANTINED => ExecutionUserAccessErrorV1::Quarantined,
                _ if status == CLAIM_SLOT_PREPARING => ExecutionUserAccessErrorV1::CoreSlotBusy,
                CLAIM_READER
                | CLAIM_WRITER
                | CLAIM_RELEASING
                | CLAIM_RETURN_RESERVED
                | CLAIM_ACTIVE_EL0
                    if status & CLAIM_NONCE_MASK != 0 =>
                {
                    ExecutionUserAccessErrorV1::CoreSlotBusy
                }
                _ => ExecutionUserAccessErrorV1::ExactOwnerLost,
            })?;
        let writer_nonce = match allocate_nonwrapping_nonce(&root_slot.next_nonce) {
            Ok(nonce) => nonce,
            Err(error) => {
                clear_prepared_claim_exact(root_slot, core_slot);
                return Err(error);
            }
        };
        core_slot.initialize_preparing_identity(
            full_pid,
            root_identity.root,
            root_identity.address_space_incarnation,
            address_revision,
            root_identity.gate_generation,
            topology_generation,
        );
        core_slot
            .claim_status
            .store(CLAIM_WRITER | writer_nonce, Ordering::Release);
        Ok(writer_nonce)
    }

    /// Reserve one real writer while leaving existing and new kernel readers
    /// legal. Only new EL0 reservations are barred. The actual core claim and
    /// nonce use the same short prefix as the existing nonwaiting writer; no
    /// global registry lock or new RegistryBusy rejection is introduced.
    fn try_begin_pending_writer(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) -> Result<ExecutionUserAccessPendingWriterV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        self.try_begin_pending_writer_with_hook(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            || {},
        )
    }

    fn try_begin_pending_writer_with_hook<BeforeBarrier>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        before_barrier: BeforeBarrier,
    ) -> Result<ExecutionUserAccessPendingWriterV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        BeforeBarrier: FnOnce(),
    {
        self.try_begin_pending_writer_with_hooks(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            before_barrier,
            || {},
            || {},
        )
    }

    fn try_begin_pending_writer_with_hooks<BeforeBarrier, ClosingObserved, AfterBarrier>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        online_core_mask: u64,
        topology_generation: u64,
        before_barrier: BeforeBarrier,
        closing_observed: ClosingObserved,
        after_barrier: AfterBarrier,
    ) -> Result<ExecutionUserAccessPendingWriterV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        BeforeBarrier: FnOnce(),
        ClosingObserved: FnMut(),
        AfterBarrier: FnOnce(),
    {
        let writer_nonce = self.prepare_writer_core_claim_with_initial_hook(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            || {},
        )?;
        self.begin_prepared_pending_writer(
            root_identity,
            full_pid,
            address_revision,
            core,
            topology_generation,
            writer_nonce,
            None,
            before_barrier,
            closing_observed,
            after_barrier,
        )
    }

    fn begin_prepared_pending_writer<BeforeBarrier, ClosingObserved, AfterBarrier>(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        topology_generation: u64,
        writer_nonce: u64,
        member: Option<usize>,
        before_barrier: BeforeBarrier,
        mut closing_observed: ClosingObserved,
        after_barrier: AfterBarrier,
    ) -> Result<ExecutionUserAccessPendingWriterV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        BeforeBarrier: FnOnce(),
        ClosingObserved: FnMut(),
        AfterBarrier: FnOnce(),
    {
        let root_slot = &self.roots[root_identity.slot];
        let core_slot = self.writer_claim_slot(core, member);
        if root_slot
            .writer_nonce
            .compare_exchange(0, writer_nonce, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            clear_unreserved_writer_core_exact(root_slot, core_slot, writer_nonce)?;
            return Err(ExecutionUserAccessErrorV1::GateClosed);
        }
        if let Err(error) = self.root_slot_exact(root_identity) {
            clear_writer_reservation_exact(root_slot, core_slot, writer_nonce)?;
            return Err(error);
        }
        before_barrier();
        loop {
            if let Some(error) = root_identity_mismatch(root_slot, root_identity) {
                clear_writer_reservation_exact(root_slot, core_slot, writer_nonce)?;
                return Err(error);
            }
            let observed = root_slot.control.load(Ordering::Acquire);
            if observed & PHASE_MASK == PHASE_CLOSING
                && observed & RETURN_BARRIER == 0
                && root_slot.writer_nonce.load(Ordering::Acquire) == writer_nonce
                && core_slot.claim_status.load(Ordering::Acquire) == (CLAIM_WRITER | writer_nonce)
            {
                // No other writer can own Closing while this exact nonce is
                // reserved. A concurrent unregister has a finite atomic-only
                // prefix and must either restore Open (claim/nonce busy) or
                // change the root identity. It never waits for this owner;
                // an infallible one waits only for peer Preparing prefixes.
                // No registry, Mapping, Cap, or resource lock is retained here.
                closing_observed();
                core::hint::spin_loop();
                continue;
            }
            if observed & (PHASE_MASK | RETURN_BARRIER) != PHASE_OPEN {
                clear_writer_reservation_exact(root_slot, core_slot, writer_nonce)?;
                return Err(ExecutionUserAccessErrorV1::GateClosed);
            }
            // Same word as the return reader increment: a reservation which
            // won first is already counted, a later one observes the barrier.
            if root_slot
                .control
                .compare_exchange_weak(
                    observed,
                    observed | RETURN_BARRIER,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                break;
            }
        }
        after_barrier();
        // An unregister which checked before our claim may have completed an
        // Open -> Closing -> Open ABA. The captured nonce prevents registration
        // reuse until this exact failed prefix is cleaned; never clear a new
        // owner's nonce or advance its generation.
        if let Some(error) = root_identity_mismatch(root_slot, root_identity) {
            clear_pending_prefix_exact(root_slot, core_slot, writer_nonce)?;
            return Err(error);
        }
        Ok(ExecutionUserAccessPendingWriterV1 {
            core: self,
            root_slot: root_identity.slot,
            root_identity,
            full_pid,
            address_revision,
            writer_nonce,
            owner_core: core,
            topology_generation,
            armed: true,
            member,
            _not_send_sync: PhantomData,
        })
    }

    fn acquire_prepared_writer_root(
        &self,
        root_identity: ExecutionUserAccessRootIdentityV1,
        full_pid: u32,
        address_revision: u64,
        core: usize,
        topology_generation: u64,
        writer_nonce: u64,
        member: Option<usize>,
    ) -> Result<ExecutionUserAccessWriterAttemptV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        let root_slot = &self.roots[root_identity.slot];
        let core_slot = self.writer_claim_slot(core, member);
        if root_slot
            .writer_nonce
            .compare_exchange(0, writer_nonce, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            if clear_unreserved_writer_core_exact(root_slot, core_slot, writer_nonce).is_err() {
                quarantine_and_fail_stop(root_slot);
            }
            return Err(ExecutionUserAccessErrorV1::GateClosed);
        }

        let observed_open = loop {
            let observed = root_slot.control.load(Ordering::Acquire);
            match observed & PHASE_MASK {
                PHASE_OPEN => {
                    if observed & RETURN_BARRIER != 0 {
                        clear_writer_reservation_exact(root_slot, core_slot, writer_nonce)?;
                        return Err(ExecutionUserAccessErrorV1::GateClosed);
                    }
                    if let Some(error) = root_identity_mismatch(root_slot, root_identity) {
                        if clear_writer_reservation_exact(root_slot, core_slot, writer_nonce)
                            .is_err()
                        {
                            quarantine_and_fail_stop(root_slot);
                        }
                        return Err(error);
                    }
                }
                PHASE_QUARANTINED => {
                    if clear_writer_reservation_exact(root_slot, core_slot, writer_nonce).is_err() {
                        quarantine_and_fail_stop(root_slot);
                    }
                    return Err(ExecutionUserAccessErrorV1::Quarantined);
                }
                _ => {
                    if clear_writer_reservation_exact(root_slot, core_slot, writer_nonce).is_err() {
                        quarantine_and_fail_stop(root_slot);
                    }
                    return Err(ExecutionUserAccessErrorV1::GateClosed);
                }
            }
            let closing = PHASE_CLOSING | (observed & READER_MASK);
            if root_slot
                .control
                .compare_exchange_weak(observed, closing, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break observed;
            }
        };

        let readers_at_close = observed_open & READER_MASK;
        if readers_at_close != 0 {
            let rollback = ExecutionUserAccessCloseRollbackOwnerV1 {
                core: self,
                root_slot: root_identity.slot,
                root_identity,
                writer_nonce,
                owner_core: core,
                armed: true,
                member,
                _not_send_sync: PhantomData,
            };
            let refreshed_root = match rollback.rollback_on_core(core) {
                Ok(refreshed_root) => refreshed_root,
                Err((_error, owner)) => {
                    core::mem::forget(owner);
                    quarantine_and_fail_stop(root_slot)
                }
            };
            return Ok(ExecutionUserAccessWriterAttemptV1::ReadersActive { refreshed_root });
        }

        root_slot.writer_pid.store(full_pid, Ordering::Relaxed);
        root_slot
            .writer_address_revision
            .store(address_revision, Ordering::Relaxed);
        root_slot.writer_core.store(core as u64, Ordering::Relaxed);
        root_slot
            .writer_topology_generation
            .store(topology_generation, Ordering::Relaxed);
        if root_slot
            .control
            .compare_exchange(
                PHASE_CLOSING,
                PHASE_EXCLUSIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            quarantine_and_fail_stop(root_slot);
        }
        Ok(ExecutionUserAccessWriterAttemptV1::Acquired(
            ExecutionUserAccessWriterOwnerV1 {
                core: self,
                root_slot: root_identity.slot,
                root_identity,
                full_pid,
                address_revision,
                writer_nonce,
                owner_core: core,
                topology_generation,
                armed: true,
                member,
                _not_send_sync: PhantomData,
            },
        ))
    }

    fn writer_claim_slot(
        &self,
        core: usize,
        member: Option<usize>,
    ) -> &ExecutionUserAccessCoreClaimSlotV1 {
        match member {
            Some(index) => &self.writer_batch_members[core][index],
            None => &self.core_claims[core],
        }
    }

    /// Nonwaiting negative-control primitive, not a production mutation entry.
    #[cfg(test)]
    fn try_acquire_writer_pair(
        &self,
        requests: [(ExecutionUserAccessRootIdentityV1, u32, u64); 2],
        core: usize,
        online: u64,
        topology: u64,
    ) -> Result<ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        self.try_acquire_writer_pair_with_hooks(requests, core, online, topology, || {}, || {})
    }

    #[cfg(test)]
    fn try_acquire_writer_pair_with_hooks<AfterPrefix, AfterFirst>(
        &self,
        requests: [(ExecutionUserAccessRootIdentityV1, u32, u64); 2],
        core: usize,
        online: u64,
        topology: u64,
        after_prefix: AfterPrefix,
        after_first: AfterFirst,
    ) -> Result<ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        AfterPrefix: FnOnce(),
        AfterFirst: FnOnce(),
    {
        let mut owner = self.prepare_writer_pair_claims(requests, core, online, topology)?;
        let nonces = owner.nonces;
        after_prefix();
        let mut after_first = Some(after_first);
        for index in 0..2 {
            let (root, pid, revision) = requests[index];
            match self.acquire_prepared_writer_root(
                root,
                pid,
                revision,
                core,
                topology,
                nonces[index],
                Some(index),
            ) {
                Ok(ExecutionUserAccessWriterAttemptV1::Acquired(member)) => {
                    owner.members[index] = Some(member)
                }
                Ok(ExecutionUserAccessWriterAttemptV1::ReadersActive { .. }) => {
                    owner.rollback_prefix_infallible();
                    return Err(ExecutionUserAccessErrorV1::ReadersActive);
                }
                Err(error) => {
                    owner.rollback_prefix_infallible();
                    return Err(error);
                }
            }
            if index == 0 {
                after_first.take().unwrap()();
            }
        }
        Ok(owner)
    }

    /// One real CPU claim publishes both members before either root closes.
    fn prepare_writer_pair_claims(
        &self,
        requests: [(ExecutionUserAccessRootIdentityV1, u32, u64); 2],
        core: usize,
        online: u64,
        topology: u64,
    ) -> Result<ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        for (root, pid, revision) in requests {
            validate_request::<CORES>(root, pid, revision, core, online, topology)?;
            if root.gate_generation == u64::MAX {
                return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
            }
            self.root_slot_exact(root)?;
        }
        if requests[0].0.root >= requests[1].0.root || requests[0].1 == requests[1].1 {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        let root0 = &self.roots[requests[0].0.slot];
        #[cfg(not(test))]
        let _irq = AccessIrqGuard::mask();
        let cpu = &self.core_claims[core];
        cpu.claim_status
            .compare_exchange(
                CLAIM_SLOT_EMPTY,
                CLAIM_SLOT_PREPARING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| ExecutionUserAccessErrorV1::CoreSlotBusy)?;
        if self.writer_batch_members[core]
            .iter()
            .any(|slot| slot.claim_status.load(Ordering::Acquire) != CLAIM_SLOT_EMPTY)
        {
            quarantine_and_fail_stop(root0);
        }
        let mut nonces = [0; 2];
        for index in 0..2 {
            nonces[index] =
                match allocate_nonwrapping_nonce(&self.roots[requests[index].0.slot].next_nonce) {
                    Ok(nonce) => nonce,
                    Err(error) => {
                        clear_prepared_claim_exact(root0, cpu);
                        return Err(error);
                    }
                };
        }
        // The real CPU remains Preparing while both member identities publish.
        // Unregister scans those member slots as well as the real CPU claim.
        for index in 0..2 {
            let (root, pid, revision) = requests[index];
            let slot = &self.writer_batch_members[core][index];
            if slot
                .claim_status
                .compare_exchange(
                    CLAIM_SLOT_EMPTY,
                    CLAIM_SLOT_PREPARING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                quarantine_and_fail_stop(root0);
            }
            slot.initialize_preparing_identity(
                pid,
                root.root,
                root.address_space_incarnation,
                revision,
                root.gate_generation,
                topology,
            );
            slot.claim_status
                .store(CLAIM_WRITER | nonces[index], Ordering::Release);
        }
        let (first, pid, revision) = requests[0];
        cpu.initialize_preparing_identity(
            pid,
            first.root,
            first.address_space_incarnation,
            revision,
            first.gate_generation,
            topology,
        );
        self.core_claims[core]
            .batch_nonce
            .store(nonces[0], Ordering::Release);
        cpu.claim_status
            .store(CLAIM_WRITER | nonces[0], Ordering::Release);
        Ok(ExecutionUserAccessWriterPairOwnerV1 {
            core: self,
            requests,
            nonces,
            owner_core: core,
            topology_generation: topology,
            members: [None, None],
            released: [false; 2],
            armed: true,
            _not_send_sync: PhantomData,
        })
    }

    /// Drain real peer readers through the same Pending mechanism as a scalar
    /// mutation. Members never escape the canonical ordered batch. On refusal,
    /// release the complete prefix before exposing the exact blocked root.
    fn try_acquire_quiescent_writer_pair(
        &self,
        requests: [(ExecutionUserAccessRootIdentityV1, u32, u64); 2],
        core: usize,
        online: u64,
        topology: u64,
        mut on_pending: impl FnMut(usize),
    ) -> Result<
        ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>,
        (
            ExecutionUserAccessErrorV1,
            Option<ExecutionUserAccessRootIdentityV1>,
        ),
    > {
        let mut owner = self
            .prepare_writer_pair_claims(requests, core, online, topology)
            .map_err(|error| (error, None))?;
        for index in 0..2 {
            let (root, pid, revision) = requests[index];
            let mut pending = match self.begin_prepared_pending_writer(
                root,
                pid,
                revision,
                core,
                topology,
                owner.nonces[index],
                Some(index),
                || {},
                || {},
                || {},
            ) {
                Ok(pending) => pending,
                Err(error) => {
                    owner.rollback_prefix_infallible();
                    return Err((error, Some(root)));
                }
            };
            loop {
                match pending.try_promote_on_core(core) {
                    Ok(ExecutionUserAccessPendingPollV1::Pending { .. }) => on_pending(index),
                    Ok(ExecutionUserAccessPendingPollV1::Acquired(member)) => {
                        owner.members[index] = Some(member);
                        break;
                    }
                    Err(_) => {
                        pending.quarantine_infallible();
                        owner.quarantine_and_fail_stop();
                    }
                }
            }
        }
        Ok(owner)
    }

    fn core_slot_is_empty(&self, core: usize) -> bool {
        self.core_claims
            .get(core)
            .is_some_and(|slot| slot.claim_status.load(Ordering::Acquire) == CLAIM_SLOT_EMPTY)
    }

    fn root_slot_for_value(
        &self,
        root: u64,
        address_space_incarnation: u64,
    ) -> Result<(usize, &ExecutionUserAccessRootSlotV1), ExecutionUserAccessErrorV1> {
        if root == 0 || address_space_incarnation == 0 {
            return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
        }
        self.roots
            .iter()
            .enumerate()
            .find(|(_, entry)| {
                entry.root.load(Ordering::Acquire) == root
                    && entry.address_space_incarnation.load(Ordering::Acquire)
                        == address_space_incarnation
            })
            .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)
    }

    fn root_slot_exact(
        &self,
        identity: ExecutionUserAccessRootIdentityV1,
    ) -> Result<&ExecutionUserAccessRootSlotV1, ExecutionUserAccessErrorV1> {
        let entry = self
            .roots
            .get(identity.slot)
            .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)?;
        if entry.root.load(Ordering::Acquire) != identity.root {
            return Err(ExecutionUserAccessErrorV1::UnknownRoot);
        }
        if entry.address_space_incarnation.load(Ordering::Acquire)
            != identity.address_space_incarnation
        {
            return Err(ExecutionUserAccessErrorV1::IncarnationMismatch);
        }
        if entry.generation.load(Ordering::Acquire) != identity.gate_generation {
            return Err(ExecutionUserAccessErrorV1::StaleRootGeneration);
        }
        if entry.control.load(Ordering::Acquire) & PHASE_MASK == PHASE_QUARANTINED {
            return Err(ExecutionUserAccessErrorV1::Quarantined);
        }
        Ok(entry)
    }

    #[cfg(test)]
    fn register_root(
        &self,
        root: u64,
        address_space_incarnation: u64,
    ) -> Result<ExecutionUserAccessRootIdentityV1, ExecutionUserAccessErrorV1> {
        self.register_root_with_created(root, address_space_incarnation)
            .map(|(identity, _created)| identity)
    }
}

impl<const ROOTS: usize, const CORES: usize>
    ExecutionUserReturnAdmissionDeferredV1<'_, ROOTS, CORES>
{
    fn poll_exact_open(
        &self,
    ) -> Result<ExecutionUserReturnAdmissionDeferredPollV1, ExecutionUserAccessErrorV1> {
        loop {
            let root_slot = self
                .core
                .roots
                .get(self.root_slot)
                .ok_or(ExecutionUserAccessErrorV1::UnknownRoot)?;
            if root_slot.root.load(Ordering::Acquire) != self.root {
                return Err(ExecutionUserAccessErrorV1::UnknownRoot);
            }
            if root_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.address_space_incarnation
            {
                return Err(ExecutionUserAccessErrorV1::IncarnationMismatch);
            }
            let control = root_slot.control.load(Ordering::Acquire);
            let generation = root_slot.generation.load(Ordering::Acquire);
            match control & PHASE_MASK {
                PHASE_QUARANTINED => return Err(ExecutionUserAccessErrorV1::Quarantined),
                PHASE_OPEN if control & RETURN_BARRIER == 0 => {
                    if root_slot.root.load(Ordering::Acquire) != self.root
                        || root_slot.address_space_incarnation.load(Ordering::Acquire)
                            != self.address_space_incarnation
                        || root_slot.generation.load(Ordering::Acquire) != generation
                        || root_slot.control.load(Ordering::Acquire) & (PHASE_MASK | RETURN_BARRIER)
                            != PHASE_OPEN
                    {
                        core::hint::spin_loop();
                        continue;
                    }
                    if generation < self.expected_open_generation {
                        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
                    }
                    return Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                        refreshed_root: ExecutionUserAccessRootIdentityV1 {
                            slot: self.root_slot,
                            root: self.root,
                            address_space_incarnation: self.address_space_incarnation,
                            gate_generation: generation,
                        },
                    });
                }
                PHASE_OPEN | PHASE_CLOSING | PHASE_EXCLUSIVE => {}
                _ => return Err(ExecutionUserAccessErrorV1::ExactOwnerLost),
            }

            let writer = match self.core.stable_writer_observation_exact(
                root_slot,
                self.root,
                self.address_space_incarnation,
                control,
                generation,
            ) {
                ExecutionUserAccessStableWriterObservationV1::Stable(writer) => writer,
                ExecutionUserAccessStableWriterObservationV1::Unstable => {
                    core::hint::spin_loop();
                    continue;
                }
                ExecutionUserAccessStableWriterObservationV1::Missing
                | ExecutionUserAccessStableWriterObservationV1::Mismatch => {
                    return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
                }
            };
            let Some(current_writer_successor) = writer.identity.gate_generation.checked_add(1)
            else {
                return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
            };
            if generation != writer.identity.gate_generation
                && generation != current_writer_successor
            {
                return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
            }
            if writer.identity == self.writer {
                if generation < self.writer.gate_generation
                    || generation > self.expected_open_generation
                {
                    return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
                }
                return Ok(ExecutionUserReturnAdmissionDeferredPollV1::WriterActive);
            }
            if generation >= self.expected_open_generation
                && writer.identity.gate_generation >= self.expected_open_generation
            {
                // The original writer's nonwrapping G+1 threshold proves that
                // its Open suffix completed. Any current successor writer is
                // classified only by a fresh admission attempt.
                return Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                    refreshed_root: ExecutionUserAccessRootIdentityV1 {
                        slot: self.root_slot,
                        root: self.root,
                        address_space_incarnation: self.address_space_incarnation,
                        gate_generation: generation,
                    },
                });
            }
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
    }
}

#[must_use = "reader custody must be returned on the exact originating core"]
#[derive(Debug)]
struct ExecutionUserAccessReaderOwnerV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    identity: ExecutionUserAccessClaimIdentityV1,
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<'core, const ROOTS: usize, const CORES: usize>
    ExecutionUserAccessReaderOwnerV1<'core, ROOTS, CORES>
{
    const fn identity(&self) -> ExecutionUserAccessClaimIdentityV1 {
        self.identity
    }

    fn admission_is_current_with<Admission>(
        &self,
        admission: Admission,
    ) -> Result<bool, ExecutionUserAccessErrorV1>
    where
        Admission: FnOnce(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        if !self.armed {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        self.core
            .held_claim_admission_with(self.root_slot, self.identity, CLAIM_READER, admission)
    }

    fn release_on_core(
        mut self,
        observed_core: usize,
    ) -> Result<(), (ExecutionUserAccessErrorV1, Self)> {
        if observed_core != self.identity.core {
            return Err((ExecutionUserAccessErrorV1::InvalidCore, self));
        }
        if let Err(error) = self.release_exact() {
            return Err((error, self));
        }
        self.armed = false;
        Ok(())
    }

    fn release_exact(&self) -> Result<(), ExecutionUserAccessErrorV1> {
        let root_slot = &self.core.roots[self.root_slot];
        let core_slot = &self.core.core_claims[self.identity.core];
        let expected_status = CLAIM_READER | self.identity.claim_nonce;
        if core_slot.claim_status.load(Ordering::Acquire) != expected_status
            || core_slot.full_pid.load(Ordering::Acquire) != self.identity.full_pid
            || core_slot.root.load(Ordering::Acquire) != self.identity.root
            || core_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.identity.address_space_incarnation
            || core_slot.address_revision.load(Ordering::Acquire) != self.identity.address_revision
            || core_slot.gate_generation.load(Ordering::Acquire) != self.identity.gate_generation
            || core_slot.topology_generation.load(Ordering::Acquire)
                != self.identity.topology_generation
        {
            quarantine_root(root_slot);
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        core_slot
            .claim_status
            .compare_exchange(
                expected_status,
                CLAIM_RELEASING | self.identity.claim_nonce,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| {
                quarantine_root(root_slot);
                ExecutionUserAccessErrorV1::ExactOwnerLost
            })?;
        if let Err(error) = decrement_reader_exact(root_slot) {
            if core_slot
                .claim_status
                .compare_exchange(
                    CLAIM_RELEASING | self.identity.claim_nonce,
                    expected_status,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                quarantine_root(root_slot);
            }
            return Err(error);
        }
        finish_releasing_core_store_only(root_slot, core_slot, self.identity.claim_nonce);
        Ok(())
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessReaderOwnerV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            let root = &self.core.roots[self.root_slot];
            quarantine_core_claim_exact(
                root,
                &self.core.core_claims[self.identity.core],
                CLAIM_READER | self.identity.claim_nonce,
                self.identity.claim_nonce,
            );
            panic!("execution user-access reader owner dropped without exact-core return");
        }
    }
}

/// Reversible return reservation. Root reader count is already held, but the
/// core claim is not yet authoritative for EL0 execution. Only the dispatch
/// frontier may consume this owner into `ActiveEL0`.
#[must_use = "a return reservation must publish ActiveEL0 or roll back exactly"]
#[derive(Debug)]
struct ExecutionUserAccessReturnReservationOwnerV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    identity: ExecutionUserAccessClaimIdentityV1,
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const ROOTS: usize, const CORES: usize>
    ExecutionUserAccessReturnReservationOwnerV1<'_, ROOTS, CORES>
{
    fn identity_is_current(&self, expected_status: u64) -> bool {
        expected_status & CLAIM_NONCE_MASK == self.identity.claim_nonce
            && self.core.held_claim_is_current(
                self.root_slot,
                self.identity,
                expected_status & CLAIM_KIND_MASK,
            )
    }

    fn admission_is_current_with<Admission>(
        &self,
        admission: Admission,
    ) -> Result<bool, ExecutionUserAccessErrorV1>
    where
        Admission: FnOnce(ExecutionUserAccessRootIdentityV1, Option<(u32, u64)>) -> bool,
    {
        if !self.armed {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        self.core.held_claim_admission_with(
            self.root_slot,
            self.identity,
            CLAIM_RETURN_RESERVED,
            admission,
        )
    }

    fn publish_active_on_core_infallible(
        mut self,
        observed_core: usize,
        online_core_mask: u64,
        topology_generation: u64,
    ) {
        let reserved = CLAIM_RETURN_RESERVED | self.identity.claim_nonce;
        if observed_core != self.identity.core
            || observed_core >= 64
            || online_core_mask & (1u64 << observed_core) == 0
            || topology_generation != self.identity.topology_generation
            || !self.identity_is_current(reserved)
        {
            let root = &self.core.roots[self.root_slot];
            quarantine_core_claim_exact(
                root,
                &self.core.core_claims[self.identity.core],
                reserved,
                self.identity.claim_nonce,
            );
            core::mem::forget(self);
            quarantine_and_fail_stop(root);
        }
        let core_slot = &self.core.core_claims[self.identity.core];
        if core_slot
            .claim_status
            .compare_exchange(
                reserved,
                CLAIM_ACTIVE_EL0 | self.identity.claim_nonce,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            let root = &self.core.roots[self.root_slot];
            quarantine_core_claim_exact(root, core_slot, reserved, self.identity.claim_nonce);
            core::mem::forget(self);
            quarantine_and_fail_stop(root);
        }
        self.armed = false;
    }

    fn rollback_exact(&mut self) {
        let root_slot = &self.core.roots[self.root_slot];
        let core_slot = &self.core.core_claims[self.identity.core];
        let reserved = CLAIM_RETURN_RESERVED | self.identity.claim_nonce;
        if !self.identity_is_current(reserved)
            || core_slot
                .claim_status
                .compare_exchange(
                    reserved,
                    CLAIM_RELEASING | self.identity.claim_nonce,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            || decrement_reader_exact(root_slot).is_err()
        {
            quarantine_core_claim_exact(root_slot, core_slot, reserved, self.identity.claim_nonce);
            quarantine_and_fail_stop(root_slot);
        }
        finish_releasing_core_store_only(root_slot, core_slot, self.identity.claim_nonce);
        self.armed = false;
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessReturnReservationOwnerV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            self.rollback_exact();
        }
    }
}

#[derive(Debug)]
enum ExecutionUserAccessPendingPollV1<'core, const ROOTS: usize, const CORES: usize> {
    Pending { readers: u64 },
    Acquired(ExecutionUserAccessWriterOwnerV1<'core, ROOTS, CORES>),
}

/// Execution admission responsibility without descriptor-mutation authority.
/// Its return barrier shares the reader-count word; kernel readers may finish
/// or enter while pending. This value is core-bound and cannot cross a queue.
#[must_use = "pending writer must promote, cancel on its core, or quarantine"]
#[derive(Debug)]
struct ExecutionUserAccessPendingWriterV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    root_identity: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
    address_revision: u64,
    writer_nonce: u64,
    owner_core: usize,
    topology_generation: u64,
    armed: bool,
    member: Option<usize>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<'core, const ROOTS: usize, const CORES: usize>
    ExecutionUserAccessPendingWriterV1<'core, ROOTS, CORES>
{
    fn identity(&self) -> ExecutionUserAccessClaimIdentityV1 {
        ExecutionUserAccessClaimIdentityV1 {
            full_pid: self.full_pid,
            root: self.root_identity.root,
            address_space_incarnation: self.root_identity.address_space_incarnation,
            address_revision: self.address_revision,
            gate_generation: self.root_identity.gate_generation,
            claim_nonce: self.writer_nonce,
            core: self.owner_core,
            topology_generation: self.topology_generation,
        }
    }

    fn matches_live(&self) -> bool {
        let root = &self.core.roots[self.root_slot];
        let claim = self.core.writer_claim_slot(self.owner_core, self.member);
        self.armed
            && self.member.is_none_or(|_| {
                self.core.batch_cpu_claim_is_current(
                    self.owner_core,
                    self.core.core_claims[self.owner_core]
                        .batch_nonce
                        .load(Ordering::Acquire),
                )
            })
            && root.root.load(Ordering::Acquire) == self.root_identity.root
            && root.address_space_incarnation.load(Ordering::Acquire)
                == self.root_identity.address_space_incarnation
            && root.generation.load(Ordering::Acquire) == self.root_identity.gate_generation
            && root.control.load(Ordering::Acquire) & (PHASE_MASK | RETURN_BARRIER)
                == RETURN_BARRIER
            && root.writer_nonce.load(Ordering::Acquire) == self.writer_nonce
            && claim.claim_status.load(Ordering::Acquire) == (CLAIM_WRITER | self.writer_nonce)
            && claim.full_pid.load(Ordering::Acquire) == self.full_pid
            && claim.root.load(Ordering::Acquire) == self.root_identity.root
            && claim.address_space_incarnation.load(Ordering::Acquire)
                == self.root_identity.address_space_incarnation
            && claim.address_revision.load(Ordering::Acquire) == self.address_revision
            && claim.gate_generation.load(Ordering::Acquire) == self.root_identity.gate_generation
            && claim.topology_generation.load(Ordering::Acquire) == self.topology_generation
    }

    /// An interrupt only requests an ordinary exception entry. It cannot
    /// release a reader or promote this writer. Kernel copies drain normally.
    fn active_el0_peer_mask(&self, online: u64) -> u64 {
        let mut peers = online & !(1u64 << self.owner_core);
        let mut targets = 0;
        while peers != 0 {
            let index = peers.trailing_zeros() as usize;
            peers &= peers - 1;
            let Some(claim) = self.core.core_claims.get(index) else {
                continue;
            };
            let status = claim.claim_status.load(Ordering::Acquire);
            if status & CLAIM_KIND_MASK == CLAIM_ACTIVE_EL0
                && claim.root.load(Ordering::Acquire) == self.root_identity.root
                && claim.address_space_incarnation.load(Ordering::Acquire)
                    == self.root_identity.address_space_incarnation
                && claim.gate_generation.load(Ordering::Acquire)
                    == self.root_identity.gate_generation
                && claim.topology_generation.load(Ordering::Acquire) == self.topology_generation
                && claim.claim_status.load(Ordering::Acquire) == status
            {
                targets |= 1u64 << index;
            }
        }
        targets
    }

    fn try_promote_on_core(
        &mut self,
        observed_core: usize,
    ) -> Result<ExecutionUserAccessPendingPollV1<'core, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    {
        self.try_promote_with_hook(observed_core, || {})
    }

    fn try_promote_with_hook<BeforePromote>(
        &mut self,
        observed_core: usize,
        before_promote: BeforePromote,
    ) -> Result<ExecutionUserAccessPendingPollV1<'core, ROOTS, CORES>, ExecutionUserAccessErrorV1>
    where
        BeforePromote: FnOnce(),
    {
        if observed_core != self.owner_core {
            return Err(ExecutionUserAccessErrorV1::InvalidCore);
        }
        if !self.matches_live() {
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        let root = &self.core.roots[self.root_slot];
        let observed = root.control.load(Ordering::Acquire);
        if observed & READER_MASK != 0 {
            return Ok(ExecutionUserAccessPendingPollV1::Pending {
                readers: observed & READER_MASK,
            });
        }
        before_promote();
        root.writer_pid.store(self.full_pid, Ordering::Relaxed);
        root.writer_address_revision
            .store(self.address_revision, Ordering::Relaxed);
        root.writer_core
            .store(self.owner_core as u64, Ordering::Relaxed);
        root.writer_topology_generation
            .store(self.topology_generation, Ordering::Relaxed);
        match root.control.compare_exchange(
            RETURN_BARRIER,
            PHASE_EXCLUSIVE,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                self.armed = false;
                Ok(ExecutionUserAccessPendingPollV1::Acquired(
                    ExecutionUserAccessWriterOwnerV1 {
                        core: self.core,
                        root_slot: self.root_slot,
                        root_identity: self.root_identity,
                        full_pid: self.full_pid,
                        address_revision: self.address_revision,
                        writer_nonce: self.writer_nonce,
                        owner_core: self.owner_core,
                        topology_generation: self.topology_generation,
                        armed: true,
                        member: self.member,
                        _not_send_sync: PhantomData,
                    },
                ))
            }
            Err(current)
                if current & (PHASE_MASK | RETURN_BARRIER) == RETURN_BARRIER
                    && self.matches_live() =>
            {
                Ok(ExecutionUserAccessPendingPollV1::Pending {
                    readers: current & READER_MASK,
                })
            }
            Err(_) => Err(ExecutionUserAccessErrorV1::ExactOwnerLost),
        }
    }

    fn cancel_on_core(
        self,
        observed_core: usize,
    ) -> Result<ExecutionUserAccessRootIdentityV1, (ExecutionUserAccessErrorV1, Self)> {
        self.cancel_with_generation_hook(observed_core, || {})
    }

    fn cancel_with_generation_hook<AfterGeneration>(
        mut self,
        observed_core: usize,
        after_generation: AfterGeneration,
    ) -> Result<ExecutionUserAccessRootIdentityV1, (ExecutionUserAccessErrorV1, Self)>
    where
        AfterGeneration: FnOnce(),
    {
        if observed_core != self.owner_core {
            return Err((ExecutionUserAccessErrorV1::InvalidCore, self));
        }
        if !self.matches_live() {
            return Err((ExecutionUserAccessErrorV1::ExactOwnerLost, self));
        }
        let Some(next_generation) = self.root_identity.gate_generation.checked_add(1) else {
            return Err((ExecutionUserAccessErrorV1::GenerationExhausted, self));
        };
        let root = &self.core.roots[self.root_slot];
        let claim = self.core.writer_claim_slot(self.owner_core, self.member);
        let prepared =
            match prepare_writer_open_suffix_exact(root, claim, self.writer_nonce, PHASE_OPEN) {
                Ok(prepared) => prepared,
                Err(error) => return Err((error, self)),
            };
        let published =
            match prepared.publish_pending_cancel_open(next_generation, after_generation) {
                Ok(published) => published,
                Err(error) => return Err((error, self)),
            };
        published.finish_store_only();
        self.armed = false;
        Ok(ExecutionUserAccessRootIdentityV1 {
            gate_generation: next_generation,
            ..self.root_identity
        })
    }

    fn quarantine_infallible(mut self) {
        quarantine_core_claim_exact(
            &self.core.roots[self.root_slot],
            self.core.writer_claim_slot(self.owner_core, self.member),
            CLAIM_WRITER | self.writer_nonce,
            self.writer_nonce,
        );
        self.armed = false;
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessPendingWriterV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            quarantine_core_claim_exact(
                &self.core.roots[self.root_slot],
                self.core.writer_claim_slot(self.owner_core, self.member),
                CLAIM_WRITER | self.writer_nonce,
                self.writer_nonce,
            );
            panic!("pending execution user-access writer lost without exact-core completion");
        }
    }
}

/// Internal only: a failed synchronous close must consume this value before
/// `try_acquire_writer` returns. It cannot be retained by an architecture path.
#[must_use = "failed close must publish a refreshed generation and roll back exactly"]
struct ExecutionUserAccessCloseRollbackOwnerV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    root_identity: ExecutionUserAccessRootIdentityV1,
    writer_nonce: u64,
    owner_core: usize,
    armed: bool,
    member: Option<usize>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const ROOTS: usize, const CORES: usize>
    ExecutionUserAccessCloseRollbackOwnerV1<'_, ROOTS, CORES>
{
    fn rollback_on_core(
        mut self,
        observed_core: usize,
    ) -> Result<ExecutionUserAccessRootIdentityV1, (ExecutionUserAccessErrorV1, Self)> {
        if observed_core != self.owner_core {
            return Err((ExecutionUserAccessErrorV1::InvalidCore, self));
        }
        let root_slot = &self.core.roots[self.root_slot];
        let core_slot = self.core.writer_claim_slot(self.owner_core, self.member);
        if root_slot.root.load(Ordering::Acquire) != self.root_identity.root
            || root_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.root_identity.address_space_incarnation
            || root_slot.generation.load(Ordering::Acquire) != self.root_identity.gate_generation
            || root_slot.writer_nonce.load(Ordering::Acquire) != self.writer_nonce
            || core_slot.claim_status.load(Ordering::Acquire) != (CLAIM_WRITER | self.writer_nonce)
            || core_slot.root.load(Ordering::Acquire) != self.root_identity.root
            || core_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.root_identity.address_space_incarnation
            || core_slot.gate_generation.load(Ordering::Acquire)
                != self.root_identity.gate_generation
        {
            quarantine_root(root_slot);
            return Err((ExecutionUserAccessErrorV1::ExactOwnerLost, self));
        }
        let Some(next_generation) = self.root_identity.gate_generation.checked_add(1) else {
            quarantine_root(root_slot);
            return Err((ExecutionUserAccessErrorV1::GenerationExhausted, self));
        };
        let prepared = match prepare_writer_open_suffix_exact(
            root_slot,
            core_slot,
            self.writer_nonce,
            PHASE_CLOSING,
        ) {
            Ok(prepared) => prepared,
            Err(error) => return Err((error, self)),
        };
        let published = match prepared.publish_rollback_open(next_generation) {
            Ok(published) => published,
            Err(error) => return Err((error, self)),
        };
        published.finish_store_only();
        self.armed = false;
        Ok(ExecutionUserAccessRootIdentityV1 {
            slot: self.root_slot,
            root: self.root_identity.root,
            address_space_incarnation: self.root_identity.address_space_incarnation,
            gate_generation: next_generation,
        })
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessCloseRollbackOwnerV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            let root = &self.core.roots[self.root_slot];
            quarantine_core_claim_exact(
                root,
                self.core.writer_claim_slot(self.owner_core, self.member),
                CLAIM_WRITER | self.writer_nonce,
                self.writer_nonce,
            );
            panic!("execution user-access close rollback owner was lost");
        }
    }
}

#[must_use = "exclusive custody must remain live through its publication suffix"]
#[derive(Debug)]
struct ExecutionUserAccessWriterOwnerV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    root_slot: usize,
    root_identity: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
    address_revision: u64,
    writer_nonce: u64,
    owner_core: usize,
    topology_generation: u64,
    armed: bool,
    member: Option<usize>,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const ROOTS: usize, const CORES: usize> ExecutionUserAccessWriterOwnerV1<'_, ROOTS, CORES> {
    const fn root_identity(&self) -> ExecutionUserAccessRootIdentityV1 {
        self.root_identity
    }

    const fn full_pid(&self) -> u32 {
        self.full_pid
    }

    const fn address_revision(&self) -> u64 {
        self.address_revision
    }

    fn matches_live(&self) -> bool {
        let root_slot = &self.core.roots[self.root_slot];
        let core_slot = self.core.writer_claim_slot(self.owner_core, self.member);
        !(root_slot.root.load(Ordering::Acquire) != self.root_identity.root
            || root_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.root_identity.address_space_incarnation
            || root_slot.generation.load(Ordering::Acquire) != self.root_identity.gate_generation
            || root_slot.control.load(Ordering::Acquire) != PHASE_EXCLUSIVE
            || root_slot.writer_nonce.load(Ordering::Acquire) != self.writer_nonce
            || root_slot.writer_pid.load(Ordering::Acquire) != self.full_pid
            || root_slot.writer_address_revision.load(Ordering::Acquire) != self.address_revision
            || root_slot.writer_core.load(Ordering::Acquire) != self.owner_core as u64
            || root_slot.writer_topology_generation.load(Ordering::Acquire)
                != self.topology_generation
            || core_slot.claim_status.load(Ordering::Acquire) != (CLAIM_WRITER | self.writer_nonce)
            || core_slot.full_pid.load(Ordering::Acquire) != self.full_pid
            || core_slot.root.load(Ordering::Acquire) != self.root_identity.root
            || core_slot.address_space_incarnation.load(Ordering::Acquire)
                != self.root_identity.address_space_incarnation
            || core_slot.address_revision.load(Ordering::Acquire) != self.address_revision
            || core_slot.gate_generation.load(Ordering::Acquire)
                != self.root_identity.gate_generation
            || core_slot.topology_generation.load(Ordering::Acquire) != self.topology_generation)
    }

    fn quarantine_infallible(mut self) {
        let root = &self.core.roots[self.root_slot];
        quarantine_core_claim_exact(
            root,
            self.core.writer_claim_slot(self.owner_core, self.member),
            CLAIM_WRITER | self.writer_nonce,
            self.writer_nonce,
        );
        self.armed = false;
    }

    fn prepare_release(
        &self,
        observed_core: usize,
    ) -> Result<(PreparedWriterOpenSuffixV1<'_>, u64), ExecutionUserAccessErrorV1> {
        if observed_core != self.owner_core {
            return Err(ExecutionUserAccessErrorV1::InvalidCore);
        }
        let root = &self.core.roots[self.root_slot];
        if !self.matches_live() {
            quarantine_root(root);
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        let Some(next) = self.root_identity.gate_generation.checked_add(1) else {
            quarantine_root(root);
            return Err(ExecutionUserAccessErrorV1::GenerationExhausted);
        };
        let suffix = prepare_writer_open_suffix_exact(
            root,
            self.core.writer_claim_slot(self.owner_core, self.member),
            self.writer_nonce,
            PHASE_EXCLUSIVE,
        )?;
        Ok((suffix, next))
    }

    /// Exclusive already excludes every successful reader and writer.
    /// A peer between lookup and admission owns only its own prefix. It must
    /// check the identity again after its increment or nonce reservation.
    /// Do not wait for that peer or write its CPU slot, even on slot reuse.
    fn retire_on_core(
        mut self,
        observed_core: usize,
        registration: Option<ExecutionUserAccessCohortRegistrationV1>,
        mut wait: impl FnMut(),
        after_release: impl FnOnce(),
    ) -> Result<(), (ExecutionUserAccessErrorV1, Self)> {
        let registry =
            RootRegistryGuardV1::acquire_waiting(&self.core.root_registry_guard, &mut wait);
        let exact = match registration {
            Some(binding) => {
                binding.full_pid == self.full_pid
                    && self.core.observe_cohort_registration_exact(binding)
                        == Ok(self.root_identity)
            }
            None => self.core.root_cohort_binding(self.root_identity) == Ok(None),
        };
        if !exact || self.member.is_some() || !self.armed {
            return Err((ExecutionUserAccessErrorV1::ExactOwnerLost, self));
        }
        let (suffix, next) = match self.prepare_release(observed_core) {
            Ok(prepared) => prepared,
            Err(error) => return Err((error, self)),
        };
        // Invalidate while Exclusive. Only the empty slot becomes Open.
        // Keep the registry through CPU Empty and the final nonce release.
        suffix.root.clear_registration();
        suffix
            .publish_exclusive_open_store_only(next)
            .finish_store_only();
        self.armed = false;
        drop(registry);
        after_release();
        Ok(())
    }

    fn release_on_core(
        mut self,
        observed_core: usize,
    ) -> Result<ExecutionUserAccessRootIdentityV1, (ExecutionUserAccessErrorV1, Self)> {
        let (prepared, next_generation) = match self.prepare_release(observed_core) {
            Ok(prepared) => prepared,
            Err(error) => return Err((error, self)),
        };
        let published = prepared.publish_exclusive_open_store_only(next_generation);
        published.finish_store_only();
        self.armed = false;
        Ok(ExecutionUserAccessRootIdentityV1 {
            slot: self.root_slot,
            root: self.root_identity.root,
            address_space_incarnation: self.root_identity.address_space_incarnation,
            gate_generation: next_generation,
        })
    }

    #[cfg(test)]
    const fn writer_nonce(&self) -> u64 {
        self.writer_nonce
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessWriterOwnerV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            let root = &self.core.roots[self.root_slot];
            quarantine_core_claim_exact(
                root,
                self.core.writer_claim_slot(self.owner_core, self.member),
                CLAIM_WRITER | self.writer_nonce,
                self.writer_nonce,
            );
            panic!("execution user-access writer owner dropped before explicit release");
        }
    }
}

/// Two root members share one actual CPU claim. No member can escape this owner.
#[must_use = "the whole writer pair must release or quarantine exactly"]
#[derive(Debug)]
struct ExecutionUserAccessWriterPairOwnerV1<'core, const ROOTS: usize, const CORES: usize> {
    core: &'core ExecutionUserAccessCoreV1<ROOTS, CORES>,
    requests: [(ExecutionUserAccessRootIdentityV1, u32, u64); 2],
    nonces: [u64; 2],
    owner_core: usize,
    topology_generation: u64,
    members: [Option<ExecutionUserAccessWriterOwnerV1<'core, ROOTS, CORES>>; 2],
    released: [bool; 2],
    armed: bool,
    _not_send_sync: PhantomData<*mut ()>,
}

impl<const ROOTS: usize, const CORES: usize>
    ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>
{
    fn batch_is_current(&self) -> bool {
        let cpu = &self.core.core_claims[self.owner_core];
        let (root, pid, revision) = self.requests[0];
        cpu.claim_status.load(Ordering::Acquire) == (CLAIM_WRITER | self.nonces[0])
            && cpu.batch_nonce.load(Ordering::Acquire) == self.nonces[0]
            && cpu.full_pid.load(Ordering::Acquire) == pid
            && cpu.root.load(Ordering::Acquire) == root.root
            && cpu.address_space_incarnation.load(Ordering::Acquire)
                == root.address_space_incarnation
            && cpu.address_revision.load(Ordering::Acquire) == revision
            && cpu.gate_generation.load(Ordering::Acquire) == root.gate_generation
            && cpu.topology_generation.load(Ordering::Acquire) == self.topology_generation
    }

    fn matches_exact(&self, pid: u32, root: u64, incarnation: u64, revision: u64) -> bool {
        self.armed
            && self.preflight_members(true)
            && self.members.iter().flatten().any(|member| {
                member.full_pid == pid
                    && member.root_identity.root == root
                    && member.root_identity.address_space_incarnation == incarnation
                    && member.address_revision == revision
                    && member.matches_live()
            })
    }

    fn preflight_members(&self, complete: bool) -> bool {
        self.batch_is_current()
            && (0..2).all(|index| {
                let (root, pid, revision) = self.requests[index];
                let claim = &self.core.writer_batch_members[self.owner_core][index];
                match self.members[index].as_ref() {
                    Some(member) => {
                        member.member == Some(index)
                            && member.owner_core == self.owner_core
                            && member.writer_nonce == self.nonces[index]
                            && member.topology_generation == self.topology_generation
                            && member.root_identity == root
                            && member.full_pid == pid
                            && member.address_revision == revision
                            && member.matches_live()
                            && root.gate_generation.checked_add(1).is_some()
                    }
                    None if complete => false,
                    None => {
                        let status = claim.claim_status.load(Ordering::Acquire);
                        status == CLAIM_SLOT_EMPTY
                            || status == (CLAIM_WRITER | self.nonces[index])
                                && claim.full_pid.load(Ordering::Acquire) == pid
                                && claim.root.load(Ordering::Acquire) == root.root
                                && claim.address_space_incarnation.load(Ordering::Acquire)
                                    == root.address_space_incarnation
                                && claim.address_revision.load(Ordering::Acquire) == revision
                                && claim.gate_generation.load(Ordering::Acquire)
                                    == root.gate_generation
                                && claim.topology_generation.load(Ordering::Acquire)
                                    == self.topology_generation
                    }
                }
            })
    }

    fn release_on_core(
        mut self,
        observed_core: usize,
    ) -> Result<(), (ExecutionUserAccessErrorV1, Self)> {
        if observed_core != self.owner_core {
            return Err((ExecutionUserAccessErrorV1::InvalidCore, self));
        }
        if !self.preflight_members(true) {
            return Err((ExecutionUserAccessErrorV1::ExactOwnerLost, self));
        }
        self.finish_members_infallible();
        Ok(())
    }

    fn rollback_prefix_infallible(mut self) {
        if !self.preflight_members(false) {
            self.quarantine_and_fail_stop();
        }
        self.finish_members_infallible();
    }

    fn finish_members_infallible(&mut self) {
        self.finish_members_with_hooks(|| {}, |_| {}, || {});
    }

    fn finish_members_with_hooks<AfterPrepared, AfterMember, AfterEmpty>(
        &mut self,
        after_prepared: AfterPrepared,
        mut after_member: AfterMember,
        after_empty: AfterEmpty,
    ) where
        AfterPrepared: FnOnce(),
        AfterMember: FnMut(usize),
        AfterEmpty: FnOnce(),
    {
        let cpu = &self.core.core_claims[self.owner_core];
        let root0 = &self.core.roots[self.requests[0].0.slot];
        if transition_writer_to_releasing_exact(root0, cpu, self.nonces[0]).is_err() {
            self.quarantine_and_fail_stop();
        }
        // Prepare every participating release before the first Open publication.
        let mut prepared = [None, None];
        for index in 0..2 {
            if self.members[index].is_some() {
                let root = &self.core.roots[self.requests[index].0.slot];
                let claim = &self.core.writer_batch_members[self.owner_core][index];
                prepared[index] = Some(
                    match prepare_writer_open_suffix_exact(
                        root,
                        claim,
                        self.nonces[index],
                        PHASE_EXCLUSIVE,
                    ) {
                        Ok(value) => value,
                        Err(_) => self.quarantine_and_fail_stop(),
                    },
                );
            }
        }
        after_prepared();
        for index in (0..2).rev() {
            if let Some(suffix) = prepared[index].take() {
                let next = self.requests[index].0.gate_generation + 1;
                suffix
                    .publish_exclusive_open_store_only(next)
                    .finish_store_only();
                // This member is known released. Never touch its root metadata again.
                self.released[index] = true;
                self.members[index].as_mut().unwrap().armed = false;
                drop(self.members[index].take());
            } else {
                let claim = &self.core.writer_batch_members[self.owner_core][index];
                if claim.claim_status.load(Ordering::Acquire) != CLAIM_SLOT_EMPTY {
                    let root = &self.core.roots[self.requests[index].0.slot];
                    if clear_unreserved_writer_core_exact(root, claim, self.nonces[index]).is_err()
                    {
                        self.quarantine_and_fail_stop();
                    }
                }
            }
            after_member(index);
        }
        // batch_nonce is immutable through Releasing and Empty. Only the next
        // Preparing owner may overwrite it; no post-Empty metadata cleanup.
        // Both roots may already have new owners. This final suffix must not
        // reference them, including on loss of the actual CPU claim.
        if cpu
            .claim_status
            .compare_exchange(
                CLAIM_RELEASING | self.nonces[0],
                CLAIM_SLOT_EMPTY,
                Ordering::Release,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.quarantine_and_fail_stop();
        }
        self.armed = false;
        after_empty();
    }

    fn quarantine_inner(&mut self) {
        for index in 0..2 {
            if self.released[index] {
                continue;
            }
            if let Some(member) = self.members[index].take() {
                member.quarantine_infallible();
            } else {
                let root = &self.core.roots[self.requests[index].0.slot];
                let claim = &self.core.writer_batch_members[self.owner_core][index];
                let status = claim.claim_status.load(Ordering::Acquire);
                // Unprocessed member storage is not root ownership. Preserve
                // a foreign writer (or a member already rolled back to Open).
                if root.writer_nonce.load(Ordering::Acquire) == self.nonces[index] {
                    quarantine_root(root);
                }
                if matches!(status & CLAIM_KIND_MASK, CLAIM_WRITER | CLAIM_RELEASING)
                    && status & CLAIM_NONCE_MASK == self.nonces[index]
                {
                    let _ = claim.claim_status.compare_exchange(
                        status,
                        CLAIM_QUARANTINED | self.nonces[index],
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
            }
        }
        // CPU-only exact quarantine: never mutate roots after known release,
        // nor overwrite a foreign/new CPU claim if the old epoch was lost.
        let cpu = &self.core.core_claims[self.owner_core];
        let status = cpu.claim_status.load(Ordering::Acquire);
        if matches!(status & CLAIM_KIND_MASK, CLAIM_WRITER | CLAIM_RELEASING)
            && status & CLAIM_NONCE_MASK == self.nonces[0]
            && cpu.batch_nonce.load(Ordering::Acquire) == self.nonces[0]
        {
            let _ = cpu.claim_status.compare_exchange(
                status,
                CLAIM_QUARANTINED | self.nonces[0],
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        self.armed = false;
    }

    #[track_caller]
    fn quarantine_and_fail_stop(&mut self) -> ! {
        self.quarantine_inner();
        #[cfg(test)]
        panic!("execution user-access writer pair lost exact custody");
        #[cfg(not(test))]
        crate::stop::kernel_stop(
            abi::stop_record::StopClass::Quarantine,
            crate::stop::ExecutionUserAccessStopReason::WriterPairQuarantine,
            &[],
        );
    }
}

impl<const ROOTS: usize, const CORES: usize> Drop
    for ExecutionUserAccessWriterPairOwnerV1<'_, ROOTS, CORES>
{
    fn drop(&mut self) {
        if self.armed {
            self.quarantine_inner();
            panic!("execution user-access writer pair dropped before explicit release");
        }
    }
}

struct RootRegistryGuardV1<'guard> {
    guard: &'guard AtomicU64,
    // Field drop restores the previous mask only after unlocking.
    #[cfg(not(test))]
    _irq: AccessIrqGuard,
}

impl<'guard> RootRegistryGuardV1<'guard> {
    fn try_acquire(guard: &'guard AtomicU64) -> Result<Self, ExecutionUserAccessErrorV1> {
        #[cfg(not(test))]
        let irq = AccessIrqGuard::mask();
        guard
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ExecutionUserAccessErrorV1::RegistryBusy)?;
        Ok(Self {
            guard,
            #[cfg(not(test))]
            _irq: irq,
        })
    }

    /// No holder takes an outer lock. A nonexclusive unregister can
    /// observe a Preparing prefix, which uses only local atomic operations
    /// with IRQs masked and never attempts to take the registry guard.
    fn acquire_waiting(guard: &'guard AtomicU64, wait: &mut impl FnMut()) -> Self {
        loop {
            if let Ok(owner) = Self::try_acquire(guard) {
                return owner;
            }
            wait();
        }
    }
}

impl Drop for RootRegistryGuardV1<'_> {
    fn drop(&mut self) {
        self.guard.store(0, Ordering::Release);
    }
}

fn validate_request<const CORES: usize>(
    root_identity: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
    address_revision: u64,
    core: usize,
    online_core_mask: u64,
    topology_generation: u64,
) -> Result<(), ExecutionUserAccessErrorV1> {
    if root_identity.root == 0
        || root_identity.address_space_incarnation == 0
        || root_identity.gate_generation == 0
        || full_pid == 0
        || address_revision == 0
        || topology_generation == 0
    {
        return Err(ExecutionUserAccessErrorV1::InvalidIdentity);
    }
    if core >= CORES || core >= 64 {
        return Err(ExecutionUserAccessErrorV1::InvalidCore);
    }
    if online_core_mask & (1u64 << core) == 0 {
        return Err(ExecutionUserAccessErrorV1::CoreOffline);
    }
    Ok(())
}

fn root_identity_mismatch(
    root: &ExecutionUserAccessRootSlotV1,
    identity: ExecutionUserAccessRootIdentityV1,
) -> Option<ExecutionUserAccessErrorV1> {
    if root.root.load(Ordering::Acquire) != identity.root {
        return Some(ExecutionUserAccessErrorV1::UnknownRoot);
    }
    if root.address_space_incarnation.load(Ordering::Acquire) != identity.address_space_incarnation
    {
        return Some(ExecutionUserAccessErrorV1::IncarnationMismatch);
    }
    (root.generation.load(Ordering::Acquire) != identity.gate_generation)
        .then_some(ExecutionUserAccessErrorV1::StaleRootGeneration)
}

fn claim_blocks_unregister(
    claim: &ExecutionUserAccessCoreClaimSlotV1,
    identity: ExecutionUserAccessRootIdentityV1,
) -> bool {
    let status = claim.claim_status.load(Ordering::Acquire);
    if status == CLAIM_SLOT_EMPTY {
        return false;
    }
    if status == CLAIM_SLOT_PREPARING {
        return true;
    }
    claim.root.load(Ordering::Acquire) == identity.root
        && claim.address_space_incarnation.load(Ordering::Acquire)
            == identity.address_space_incarnation
}

/// Infallible unregister scans while it holds Closing, so a peer claim still
/// Preparing can no longer join this root: it is waited for and never read,
/// because its identity words may still be a previous owner's. A settled
/// claim blocks exactly when it names this root, read between two equal
/// status words (the claim nonce makes a reused slot differ).
fn settled_claim_blocks_unregister(
    claim: &ExecutionUserAccessCoreClaimSlotV1,
    identity: ExecutionUserAccessRootIdentityV1,
    wait: &mut impl FnMut(),
) -> bool {
    loop {
        let status = claim.claim_status.load(Ordering::Acquire);
        if status == CLAIM_SLOT_EMPTY {
            return false;
        }
        if status == CLAIM_SLOT_PREPARING {
            wait();
            continue;
        }
        let names_root = claim.root.load(Ordering::Acquire) == identity.root
            && claim.address_space_incarnation.load(Ordering::Acquire)
                == identity.address_space_incarnation;
        if claim.claim_status.load(Ordering::Acquire) == status {
            return names_root;
        }
    }
}

fn clear_prepared_claim_exact(
    root: &ExecutionUserAccessRootSlotV1,
    slot: &ExecutionUserAccessCoreClaimSlotV1,
) {
    if slot.claim_status.load(Ordering::Acquire) != CLAIM_SLOT_PREPARING {
        quarantine_and_fail_stop(root);
    }
    if slot
        .claim_status
        .compare_exchange(
            CLAIM_SLOT_PREPARING,
            CLAIM_SLOT_EMPTY,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        quarantine_and_fail_stop(root);
    }
}

fn transition_writer_to_releasing_exact(
    root: &ExecutionUserAccessRootSlotV1,
    slot: &ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
) -> Result<(), ExecutionUserAccessErrorV1> {
    let expected = CLAIM_WRITER | writer_nonce;
    if slot
        .claim_status
        .compare_exchange(
            expected,
            CLAIM_RELEASING | writer_nonce,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        quarantine_root(root);
        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
    }
    Ok(())
}

fn finish_releasing_core_store_only(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    claim_nonce: u64,
) {
    finish_releasing_core_with_hooks(root, core, claim_nonce, || {}, || {});
}

fn finish_releasing_core_with_hooks<BeforeEmpty, AfterEmpty>(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    claim_nonce: u64,
    before_empty: BeforeEmpty,
    after_empty: AfterEmpty,
) where
    BeforeEmpty: FnOnce(),
    AfterEmpty: FnOnce(),
{
    let expected = CLAIM_RELEASING | (claim_nonce & CLAIM_NONCE_MASK);
    if core.claim_status.load(Ordering::Acquire) != expected {
        quarantine_and_fail_stop(root);
    }
    before_empty();
    if core
        .claim_status
        .compare_exchange(
            expected,
            CLAIM_SLOT_EMPTY,
            Ordering::Release,
            Ordering::Acquire,
        )
        .is_err()
    {
        quarantine_and_fail_stop(root);
    }
    // EMPTY is the sole and final cleanup publication. Identity words remain
    // stale and ignored until the next EMPTY -> PREPARING owner overwrites all
    // fields before publishing Reader or Writer.
    after_empty();
}

fn clear_unreserved_writer_core_exact(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
) -> Result<(), ExecutionUserAccessErrorV1> {
    transition_writer_to_releasing_exact(root, core, writer_nonce)?;
    finish_releasing_core_store_only(root, core, writer_nonce);
    Ok(())
}

fn clear_writer_reservation_exact(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
) -> Result<(), ExecutionUserAccessErrorV1> {
    transition_writer_to_releasing_exact(root, core, writer_nonce)?;
    if root.writer_nonce.load(Ordering::Acquire) != writer_nonce {
        quarantine_root(root);
        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
    }
    finish_releasing_core_store_only(root, core, writer_nonce);
    root.writer_nonce
        .compare_exchange(writer_nonce, 0, Ordering::Release, Ordering::Acquire)
        .map_err(|_| {
            quarantine_root(root);
            ExecutionUserAccessErrorV1::ExactOwnerLost
        })?;
    Ok(())
}

/// Undo only our successful barrier CAS after a stale prefix, not an admitted
/// writer. A root registry may have retired the old identity, but registration
/// cannot reuse its slot until our exact nonce is cleared last.
fn clear_pending_prefix_exact(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
) -> Result<(), ExecutionUserAccessErrorV1> {
    if root.writer_nonce.load(Ordering::Acquire) != writer_nonce {
        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
    }
    transition_writer_to_releasing_exact(root, core, writer_nonce)?;
    loop {
        let observed = root.control.load(Ordering::Acquire);
        if observed & (PHASE_MASK | RETURN_BARRIER) != RETURN_BARRIER {
            quarantine_root(root);
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        if root
            .control
            .compare_exchange_weak(
                observed,
                observed & READER_MASK,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            break;
        }
    }
    finish_releasing_core_store_only(root, core, writer_nonce);
    root.writer_nonce
        .compare_exchange(writer_nonce, 0, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| ExecutionUserAccessErrorV1::ExactOwnerLost)?;
    Ok(())
}

#[must_use = "prepared writer release retains a nonempty Releasing claim"]
struct PreparedWriterOpenSuffixV1<'slot> {
    root: &'slot ExecutionUserAccessRootSlotV1,
    core: &'slot ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
}

#[must_use = "published writer release must finish its store-only root and core cleanup"]
struct PublishedWriterOpenSuffixV1<'slot> {
    root: &'slot ExecutionUserAccessRootSlotV1,
    core: &'slot ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
}

fn prepare_writer_open_suffix_exact<'slot>(
    root: &'slot ExecutionUserAccessRootSlotV1,
    core: &'slot ExecutionUserAccessCoreClaimSlotV1,
    writer_nonce: u64,
    expected_phase: u64,
) -> Result<PreparedWriterOpenSuffixV1<'slot>, ExecutionUserAccessErrorV1> {
    let observed_control = root.control.load(Ordering::Acquire);
    let phase_matches = if expected_phase == PHASE_EXCLUSIVE {
        observed_control == PHASE_EXCLUSIVE
    } else {
        observed_control & PHASE_MASK == expected_phase
    };
    if !phase_matches {
        quarantine_root(root);
        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
    }
    transition_writer_to_releasing_exact(root, core, writer_nonce)?;
    if root.writer_nonce.load(Ordering::Acquire) != writer_nonce {
        quarantine_root(root);
        return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
    }
    Ok(PreparedWriterOpenSuffixV1 {
        root,
        core,
        writer_nonce,
    })
}

impl<'slot> PreparedWriterOpenSuffixV1<'slot> {
    fn publish_pending_cancel_open<AfterGeneration>(
        self,
        next_generation: u64,
        after_generation: AfterGeneration,
    ) -> Result<PublishedWriterOpenSuffixV1<'slot>, ExecutionUserAccessErrorV1>
    where
        AfterGeneration: FnOnce(),
    {
        self.root
            .generation
            .store(next_generation, Ordering::Release);
        after_generation();
        loop {
            let observed = self.root.control.load(Ordering::Acquire);
            if observed & (PHASE_MASK | RETURN_BARRIER) != RETURN_BARRIER {
                quarantine_root(self.root);
                return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
            }
            if self
                .root
                .control
                .compare_exchange_weak(
                    observed,
                    observed & READER_MASK,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                return Ok(PublishedWriterOpenSuffixV1 {
                    root: self.root,
                    core: self.core,
                    writer_nonce: self.writer_nonce,
                });
            }
        }
    }

    fn publish_exclusive_open_store_only(
        self,
        next_generation: u64,
    ) -> PublishedWriterOpenSuffixV1<'slot> {
        self.root
            .generation
            .store(next_generation, Ordering::Release);
        self.root.control.store(PHASE_OPEN, Ordering::Release);
        PublishedWriterOpenSuffixV1 {
            root: self.root,
            core: self.core,
            writer_nonce: self.writer_nonce,
        }
    }

    fn publish_rollback_open(
        self,
        next_generation: u64,
    ) -> Result<PublishedWriterOpenSuffixV1<'slot>, ExecutionUserAccessErrorV1> {
        self.root
            .generation
            .store(next_generation, Ordering::Release);
        loop {
            let observed = self.root.control.load(Ordering::Acquire);
            if observed & PHASE_MASK != PHASE_CLOSING {
                quarantine_root(self.root);
                return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
            }
            if self
                .root
                .control
                .compare_exchange_weak(
                    observed,
                    observed & READER_MASK,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                return Ok(PublishedWriterOpenSuffixV1 {
                    root: self.root,
                    core: self.core,
                    writer_nonce: self.writer_nonce,
                });
            }
        }
    }
}

impl PublishedWriterOpenSuffixV1<'_> {
    fn finish_store_only(self) {
        self.finish_store_only_with_hook(|| {});
    }

    fn finish_store_only_with_hook<AfterCoreEmpty>(self, after_core_empty: AfterCoreEmpty)
    where
        AfterCoreEmpty: FnOnce(),
    {
        // The exact nonce remains reserved through Generation/Open. Readers
        // may enter once Open is visible, but every competing writer still
        // fails its 0 -> nonce reservation until this infallible suffix clears
        // the old metadata, publishes the exact core Empty transition, and
        // publishes root nonce=0 last.
        self.root.writer_pid.store(0, Ordering::Relaxed);
        self.root
            .writer_address_revision
            .store(0, Ordering::Relaxed);
        self.root.writer_core.store(0, Ordering::Relaxed);
        self.root
            .writer_topology_generation
            .store(0, Ordering::Relaxed);
        finish_releasing_core_with_hooks(
            self.root,
            self.core,
            self.writer_nonce,
            || {},
            after_core_empty,
        );
        if self
            .root
            .writer_nonce
            .compare_exchange(self.writer_nonce, 0, Ordering::Release, Ordering::Acquire)
            .is_err()
        {
            quarantine_and_fail_stop(self.root);
        }
    }
}

fn writer_metadata_snapshot(
    root: &ExecutionUserAccessRootSlotV1,
) -> ExecutionUserAccessWriterMetadataV1 {
    ExecutionUserAccessWriterMetadataV1 {
        full_pid: root.writer_pid.load(Ordering::Acquire),
        address_revision: root.writer_address_revision.load(Ordering::Acquire),
        core: root.writer_core.load(Ordering::Acquire),
        topology_generation: root.writer_topology_generation.load(Ordering::Acquire),
    }
}

fn allocate_nonwrapping_nonce(counter: &AtomicU64) -> Result<u64, ExecutionUserAccessErrorV1> {
    counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            (current != 0 && current < CLAIM_NONCE_MASK).then_some(current + 1)
        })
        .map_err(|_| ExecutionUserAccessErrorV1::NonceExhausted)
}

fn quarantine_core_claim_exact(
    root: &ExecutionUserAccessRootSlotV1,
    core: &ExecutionUserAccessCoreClaimSlotV1,
    expected_status: u64,
    nonce: u64,
) {
    quarantine_root(root);
    let quarantined = CLAIM_QUARANTINED | (nonce & CLAIM_NONCE_MASK);
    let observed = core.claim_status.load(Ordering::Acquire);
    if observed == quarantined {
        return;
    }
    let expected_kind = expected_status & CLAIM_KIND_MASK;
    let acceptable_observed = observed == expected_status
        || (matches!(
            expected_kind,
            CLAIM_WRITER | CLAIM_READER | CLAIM_RETURN_RESERVED | CLAIM_ACTIVE_EL0
        ) && observed == (CLAIM_RELEASING | (nonce & CLAIM_NONCE_MASK)));
    if !acceptable_observed {
        panic!("execution user-access per-core quarantine identity was lost");
    }
    if core
        .claim_status
        .compare_exchange(observed, quarantined, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        panic!("execution user-access per-core quarantine identity was lost");
    }
}

fn decrement_reader_exact(
    root: &ExecutionUserAccessRootSlotV1,
) -> Result<(), ExecutionUserAccessErrorV1> {
    loop {
        let observed = root.control.load(Ordering::Acquire);
        let readers = observed & READER_MASK;
        if readers == 0 {
            quarantine_root(root);
            return Err(ExecutionUserAccessErrorV1::ExactOwnerLost);
        }
        let replacement = (observed & !READER_MASK) | (readers - 1);
        if root
            .control
            .compare_exchange_weak(observed, replacement, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(());
        }
    }
}

fn quarantine_root(root: &ExecutionUserAccessRootSlotV1) {
    loop {
        let observed = root.control.load(Ordering::Acquire);
        if observed & PHASE_MASK == PHASE_QUARANTINED {
            return;
        }
        let quarantined = PHASE_QUARANTINED | (observed & READER_MASK);
        if root
            .control
            .compare_exchange_weak(observed, quarantined, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return;
        }
    }
}

#[track_caller]
fn quarantine_and_fail_stop(root: &ExecutionUserAccessRootSlotV1) -> ! {
    quarantine_root(root);
    #[cfg(test)]
    panic!("execution user-access invariant failed; root quarantined");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Quarantine,
        crate::stop::ExecutionUserAccessStopReason::RootQuarantine,
        &[],
    );
}

const ACTIVE_TOPOLOGY_KIND_MASK: u64 = 0b11 << 62;
const ACTIVE_TOPOLOGY_NONCE_MASK: u64 = !ACTIVE_TOPOLOGY_KIND_MASK;
const ACTIVE_TOPOLOGY_EMPTY: u64 = 0;
const ACTIVE_TOPOLOGY_PREPARING: u64 = 0b01 << 62;
const ACTIVE_TOPOLOGY_ACTIVE: u64 = 0b10 << 62;
const ACTIVE_TOPOLOGY_RELEASING: u64 = 0b11 << 62;

/// Allocation-free custody for one non-Copy topology reader per core. Entry
/// never waits: it either owns the exact Active nonce or fails closed. The
/// UnsafeCell is accessed only by the successful status transitions below.
struct ExecutionUserActiveTopologySlotV1<T> {
    status: AtomicU64,
    owner: UnsafeCell<MaybeUninit<T>>,
}

impl<T> ExecutionUserActiveTopologySlotV1<T> {
    const fn new() -> Self {
        Self {
            status: AtomicU64::new(ACTIVE_TOPOLOGY_EMPTY),
            owner: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }
}

// The atomic FSM grants exclusive write/read access to `owner`; T crosses no
// core except through a Send move into and out of its exact per-core slot.
unsafe impl<T: Send> Sync for ExecutionUserActiveTopologySlotV1<T> {}

struct ExecutionUserActiveTopologySlotsV1<T, const CORES: usize> {
    slots: [ExecutionUserActiveTopologySlotV1<T>; CORES],
}

impl<T, const CORES: usize> ExecutionUserActiveTopologySlotsV1<T, CORES> {
    const fn new() -> Self {
        Self {
            slots: [const { ExecutionUserActiveTopologySlotV1::new() }; CORES],
        }
    }

    fn install_active(&self, core: usize, nonce: u64, owner: T) -> Result<(), T> {
        self.install_active_with_hook(core, nonce, owner, || {})
    }

    fn install_active_with_hook<AfterOwnerWrite>(
        &self,
        core: usize,
        nonce: u64,
        owner: T,
        after_owner_write: AfterOwnerWrite,
    ) -> Result<(), T>
    where
        AfterOwnerWrite: FnOnce(),
    {
        let Some(slot) = self.slots.get(core) else {
            return Err(owner);
        };
        if nonce == 0 || nonce > ACTIVE_TOPOLOGY_NONCE_MASK {
            return Err(owner);
        }
        let preparing = ACTIVE_TOPOLOGY_PREPARING | nonce;
        if slot
            .status
            .compare_exchange(
                ACTIVE_TOPOLOGY_EMPTY,
                preparing,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(owner);
        }
        // SAFETY: Empty -> Preparing is the unique writer transition. From
        // this point any panic intentionally leaves Preparing and the owner
        // initialized, retaining the topology reader as fail-closed custody.
        unsafe { (*slot.owner.get()).write(owner) };
        after_owner_write();
        slot.status
            .compare_exchange(
                preparing,
                ACTIVE_TOPOLOGY_ACTIVE | nonce,
                Ordering::Release,
                Ordering::Acquire,
            )
            .unwrap_or_else(|_| panic!("active topology Preparing owner was lost"));
        Ok(())
    }

    fn is_empty_on_core(&self, core: usize) -> bool {
        self.slots
            .get(core)
            .is_some_and(|slot| slot.status.load(Ordering::Acquire) == ACTIVE_TOPOLOGY_EMPTY)
    }

    fn is_active_exact(&self, core: usize, nonce: u64) -> bool {
        nonce != 0
            && nonce <= ACTIVE_TOPOLOGY_NONCE_MASK
            && self.slots.get(core).is_some_and(|slot| {
                slot.status.load(Ordering::Acquire) == ACTIVE_TOPOLOGY_ACTIVE | nonce
            })
    }

    fn release_exact(&self, core: usize, nonce: u64) -> Result<T, ()> {
        let slot = self.slots.get(core).ok_or(())?;
        let active = ACTIVE_TOPOLOGY_ACTIVE | (nonce & ACTIVE_TOPOLOGY_NONCE_MASK);
        let releasing = ACTIVE_TOPOLOGY_RELEASING | (nonce & ACTIVE_TOPOLOGY_NONCE_MASK);
        if nonce == 0
            || nonce > ACTIVE_TOPOLOGY_NONCE_MASK
            || slot
                .status
                .compare_exchange(active, releasing, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err(());
        }
        // SAFETY: only the exact Active -> Releasing winner can read the
        // value initialized by Preparing. Empty is published only afterwards.
        let owner = unsafe { (*slot.owner.get()).assume_init_read() };
        slot.status.store(ACTIVE_TOPOLOGY_EMPTY, Ordering::Release);
        Ok(owner)
    }
}
